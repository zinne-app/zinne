//! The GraphQL body: a query, its variables and the operation to run.

use std::sync::Once;

use gpui_kit::component::highlighter::LanguageRegistry;
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_core::graphql::check_variables;
use zinne_core::model::GraphQl;

use super::graphql_assist;
use super::graphql_schema::SchemaBar;
use crate::model::WorkspaceModel;
use crate::ui::dialog::message_element;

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
    schema: Entity<SchemaBar>,
    value: GraphQl,
    _subscriptions: [Subscription; 3],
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
        let schema = cx.new(|cx| SchemaBar::new(model, cx));
        graphql_assist::install(&query, &schema, cx);
        let operation = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Only if the query has several operations")
        });
        let subscriptions = [
            cx.subscribe(&query, Self::on_input),
            cx.subscribe(&variables, Self::on_input),
            cx.subscribe(&operation, Self::on_input),
        ];
        GraphQlEditor {
            query,
            variables,
            operation,
            schema,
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
        cx.notify();
    }

    fn on_input<T>(&mut self, _: Entity<T>, event: &InputEvent, cx: &mut Context<Self>) {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let value = GraphQl {
            query: self.query.read(cx).value().to_string(),
            variables: self.variables.read(cx).value().to_string(),
            operation: self.operation.read(cx).value().to_string(),
        };
        if value != self.value {
            self.value = value.clone();
            cx.emit(value);
            cx.notify();
        }
    }

    /// What is wrong with the variables. Text with a `{{var}}` is only
    /// checked when sent, since the value decides whether it is JSON.
    fn variables_error(&self) -> Option<SharedString> {
        let text = &self.value.variables;
        if text.contains("{{") {
            return None;
        }
        let error = check_variables(text).err()?;
        Some(format!("Variables must be a JSON object: {error}").into())
    }
}

fn field(label: &'static str, control: impl IntoElement, cx: &App) -> AnyElement {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(control)
        .into_any_element()
}

impl Render for GraphQlEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        v_flex()
            .id("graphql-body")
            .test_support()
            .gap_2()
            .child(self.schema.clone())
            .child(field(
                "Query",
                div()
                    .id("graphql-query")
                    .test_support()
                    .h(px(240.))
                    .child(Editor::new(&self.query).h_full()),
                cx,
            ))
            .child(field(
                "Variables (JSON)",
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
                div()
                    .id("graphql-operation")
                    .test_support()
                    .child(Input::new(&self.operation).small()),
                cx,
            ))
    }
}
