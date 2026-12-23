//! The GraphQL body: a query, its variables and the operation to run.

use std::rc::Rc;
use std::sync::Once;
use std::time::Duration;

use gpui_kit::component::highlighter::LanguageRegistry;
use gpui_kit::component::input::{
    Editor, EditorState, Input, InputEvent, InputState, RopeExt as _,
};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, Window, div, prelude::FluentBuilder as _,
    px,
};
use zinne_core::graphql::check_variables;
use zinne_core::model::GraphQl;
use zinne_graphql::{OperationKind, Problem, Severity, operation_kind};

use super::graphql_assist::{self, Assist};
use super::graphql_schema::SchemaBar;
use crate::model::WorkspaceModel;
use crate::ui::dialog::message_element;

/// How long typing has to pause before the query is checked, so that a word
/// isn't an error while it is being written.
const CHECK_AFTER: Duration = Duration::from_millis(400);

/// Give gpui-kit's GraphQL grammar the highlight query it ships without.
fn register_language() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let registry = LanguageRegistry::singleton();
        if let Some(mut config) = registry.language("graphql") {
            config.highlights = include_str!("graphql.scm").into();
            registry.register("graphql", &config);
        }
    });
}

/// Emits the whole body on every change.
pub struct GraphQlEditor {
    query: Entity<EditorState>,
    variables: Entity<EditorState>,
    operation: Entity<InputState>,
    connection: Entity<EditorState>,
    schema: Entity<SchemaBar>,
    assist: Rc<Assist>,
    /// As of the last check; those of an edited query stay until the next.
    problems: Vec<Problem>,
    /// The check that waits for typing to pause.
    check: Option<Task<()>>,
    value: GraphQl,
    _subscriptions: [Subscription; 5],
}

impl EventEmitter<GraphQl> for GraphQlEditor {}

impl GraphQlEditor {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        register_language();
        let editor = |language: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut state = EditorState::new(window, cx).soft_wrap(true);
                state.set_highlighter(language, cx);
                state
            })
        };
        let query = editor("graphql", window, cx);
        let variables = editor("json", window, cx);
        let connection = editor("json", window, cx);
        let schema = cx.new(|cx| SchemaBar::new(model, cx));
        let assist = graphql_assist::install(&query, &schema, cx);
        let operation = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Only if the query has several operations")
        });
        let subscriptions = [
            cx.subscribe(&query, Self::on_input),
            cx.subscribe(&variables, Self::on_input),
            cx.subscribe(&operation, Self::on_input),
            cx.subscribe(&connection, Self::on_input),
            cx.observe(&schema, |this, _, cx| this.check(cx)),
        ];
        GraphQlEditor {
            query,
            variables,
            operation,
            connection,
            schema,
            assist,
            problems: Vec::new(),
            check: None,
            value: GraphQl::default(),
            _subscriptions: subscriptions,
        }
    }

    pub fn query(&self) -> &Entity<EditorState> {
        &self.query
    }

    pub fn variables(&self) -> &Entity<EditorState> {
        &self.variables
    }

    pub fn operation(&self) -> &Entity<InputState> {
        &self.operation
    }

    pub fn connection(&self) -> &Entity<EditorState> {
        &self.connection
    }

    pub fn schema(&self) -> &Entity<SchemaBar> {
        &self.schema
    }

    /// Show `value`. Emits nothing.
    pub fn set_value(&mut self, value: &GraphQl, window: &mut Window, cx: &mut Context<Self>) {
        self.value = value.clone();
        self.query
            .update(cx, |s, cx| s.set_value(value.query.clone(), window, cx));
        self.variables
            .update(cx, |s, cx| s.set_value(value.variables.clone(), window, cx));
        self.operation
            .update(cx, |s, cx| s.set_value(value.operation.clone(), window, cx));
        self.connection.update(cx, |s, cx| {
            s.set_value(value.connection.clone(), window, cx)
        });
        self.check(cx);
    }

    /// Check the query now.
    fn check(&mut self, cx: &mut Context<Self>) {
        self.check = None;
        self.problems = self.assist.check(&self.value, &self.query, cx);
        cx.notify();
    }

    /// Go to the problem the query's label shows.
    fn go_to_problem(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.first_problem().map(|p| p.span.start) else {
            return;
        };
        self.query.update(cx, |s, cx| {
            let position = s.text().offset_to_position(at);
            s.set_cursor_position(position, window, cx);
            s.focus(window, cx);
        });
    }

    fn on_input<T>(&mut self, _: Entity<T>, event: &InputEvent, cx: &mut Context<Self>) {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let value = GraphQl {
            query: self.query.read(cx).value().to_string(),
            variables: self.variables.read(cx).value().to_string(),
            operation: self.operation.read(cx).value().to_string(),
            connection: self.connection.read(cx).value().to_string(),
        };
        if value != self.value {
            self.value = value.clone();
            cx.emit(value);
            self.assist.clear();
            self.check = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(CHECK_AFTER).await;
                this.update(cx, |this, cx| this.check(cx)).ok();
            }));
            cx.notify();
        }
    }

    /// What is wrong with the variables. Text with a `{{var}}` is only
    /// checked when sent, since the value decides whether it is JSON.
    fn variables_error(&self) -> Option<SharedString> {
        json_error("Variables", &self.value.variables)
    }

    /// Whether the connection params matter: for a subscription, and while
    /// there are any, so they are never saved unseen.
    fn shows_connection(&self) -> bool {
        !self.value.connection.trim().is_empty()
            || operation_kind(&self.value.query, &self.value.operation)
                == Some(OperationKind::Subscription)
    }
}

fn json_error(what: &str, text: &str) -> Option<SharedString> {
    if text.contains("{{") {
        return None;
    }
    let error = check_variables(text).err()?;
    Some(format!("{what} must be a JSON object: {error}").into())
}

/// A label and its control, with a `note` at the label's right.
fn field(
    label: &'static str,
    note: Option<AnyElement>,
    control: impl IntoElement,
    cx: &App,
) -> AnyElement {
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap_3()
                .text_sm()
                .child(
                    div()
                        .flex_none()
                        .text_color(cx.theme().muted_foreground)
                        .child(label),
                )
                .children(note),
        )
        .child(control)
        .into_any_element()
}

impl GraphQlEditor {
    /// How many problems the query has, and the first.
    fn problem_note(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let first = self.first_problem()?;
        // The query may have been cut short since it was checked.
        let before = self.value.query.get(..first.span.start)?;
        let line = before.matches('\n').count() + 1;
        // The count first, as a long message is cut short.
        let count = match self.problems.len() {
            1 => String::new(),
            n => format!("{n} problems · "),
        };
        let text = SharedString::from(format!("{count}Line {line}: {}", first.message));
        let color = match first.severity {
            Severity::Error => cx.theme().danger,
            Severity::Warning => cx.theme().warning,
        };
        Some(
            div()
                .id("graphql-query-problem")
                .aria_label(text.clone())
                .test_support()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_color(color)
                .cursor_pointer()
                .child(text)
                .on_click(cx.listener(|this, _, window, cx| this.go_to_problem(window, cx)))
                .into_any_element(),
        )
    }

    /// The first error, or else the first warning.
    fn first_problem(&self) -> Option<&Problem> {
        let mut problems = self.problems.iter();
        problems
            .find(|p| p.severity == Severity::Error)
            .or(self.problems.first())
    }
}

impl Render for GraphQlEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        let problem = self.problem_note(cx);
        v_flex()
            .id("graphql-body")
            .test_support()
            .gap_2()
            .child(self.schema.clone())
            .child(field(
                "Query",
                problem,
                div()
                    .id("graphql-query")
                    .test_support()
                    .h(px(240.))
                    .child(Editor::new(&self.query).h_full()),
                cx,
            ))
            .child(field(
                "Variables (JSON)",
                None,
                div()
                    .id("graphql-variables")
                    .test_support()
                    .h(px(120.))
                    .child(Editor::new(&self.variables).h_full()),
                cx,
            ))
            .when_some(self.variables_error(), |el, error| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(danger)
                        .child(message_element("graphql-variables-error", error)),
                )
            })
            .child(field(
                "Operation name",
                None,
                div()
                    .id("graphql-operation")
                    .test_support()
                    .child(Input::new(&self.operation).small()),
                cx,
            ))
            .when(self.shows_connection(), |el| {
                let error = json_error("Connection params", &self.value.connection);
                let note = "Sent first, often with a token";
                let note = div().text_color(cx.theme().muted_foreground).child(note);
                el.child(field(
                    "Connection params (JSON)",
                    Some(note.into_any_element()),
                    div()
                        .id("graphql-connection")
                        .test_support()
                        .h(px(100.))
                        .child(Editor::new(&self.connection).h_full()),
                    cx,
                ))
                .when_some(error, |el, error| {
                    el.child(
                        div()
                            .text_sm()
                            .text_color(danger)
                            .child(message_element("graphql-connection-error", error)),
                    )
                })
            })
    }
}
