//! The Body sub-tab: a type select and the editor for that type.

use std::path::{Component, Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme as _, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_core::model::{Body, GraphQl, KeyValue, Part, PartValue};

use super::choice::{Choice, label_of};
use super::graphql::GraphQlEditor;
use super::kv_table::{BlankRowTable, KvTable, all_empty, enabled_box, on_row_input};
use crate::model::WorkspaceModel;
use crate::ui::buttons::delete_button;

/// The body types: the id the file stores and the name the select shows.
pub const BODY_KINDS: [Choice; 8] = [
    Choice::new("none", "None"),
    Choice::new("json", "JSON"),
    Choice::new("text", "Text"),
    Choice::new("xml", "XML"),
    Choice::new("graphql", "GraphQL"),
    Choice::new("form-urlencoded", "Form URL-Encoded"),
    Choice::new("multipart", "Multipart Form"),
    Choice::new("file", "Binary File"),
];

/// The select's name for the body's type.
pub fn body_kind(body: &Body) -> &'static str {
    match body {
        Body::None => "none",
        Body::Json(_) => "json",
        Body::Text(_) => "text",
        Body::Xml(_) => "xml",
        Body::GraphQl(_) => "graphql",
        Body::FormUrlEncoded(_) => "form-urlencoded",
        Body::Multipart(_) => "multipart",
        Body::File(_) => "file",
    }
}

/// An empty body of type `kind`: switching type keeps nothing of the old one.
fn empty_body(kind: &str) -> Body {
    match kind {
        "json" => Body::Json(String::new()),
        "text" => Body::Text(String::new()),
        "xml" => Body::Xml(String::new()),
        "graphql" => Body::GraphQl(Box::default()),
        "form-urlencoded" => Body::FormUrlEncoded(Vec::new()),
        "multipart" => Body::Multipart(Vec::new()),
        "file" => Body::File(PathBuf::new()),
        _ => Body::None,
    }
}

/// `picked` relative to the collection `root`, with `/` separators, when it
/// is inside it; `None` when it is outside. Requests resolve file paths
/// against the root, so a relative path works in every checkout.
pub fn collection_relative(root: &Path, picked: &Path) -> Option<PathBuf> {
    let rel = picked.strip_prefix(root).ok()?;
    let parts = rel
        .components()
        .map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    (!parts.is_empty()).then(|| PathBuf::from(parts.join("/")))
}

/// Ask for one file, off the UI thread, and hand `f` the path to store:
/// relative to the collection `root` when inside it. A file outside it keeps
/// its absolute path, with a warning that teammates won't have it.
fn pick_file<T: 'static>(
    root: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<T>,
    f: impl FnOnce(&mut T, PathBuf, &mut Window, &mut Context<T>) + 'static,
) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    cx.spawn_in(window, async move |this, cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };
        this.update_in(cx, |this, window, cx| {
            let stored = match root.and_then(|root| collection_relative(&root, &path)) {
                Some(rel) => rel,
                None => {
                    let name = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy();
                    let message =
                        format!("{name} is outside the collection; teammates won't have it");
                    window.push_notification(Notification::warning(message), cx);
                    path
                }
            };
            f(this, stored, window, cx)
        })
        .ok();
    })
    .detach();
}

pub struct BodyEditor {
    kind: Entity<SelectState<Vec<Choice>>>,
    /// json, text and xml.
    editor: Entity<EditorState>,
    graphql: Entity<GraphQlEditor>,
    form: Entity<KvTable>,
    parts: Entity<PartsTable>,
    file: Entity<InputState>,
    /// What the editor holds: the last body emitted or set.
    body: Body,
    /// The collection root picked files are stored relative to.
    root: Option<PathBuf>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Body> for BodyEditor {}

impl BodyEditor {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kind = cx.new(|cx| {
            SelectState::new(BODY_KINDS.to_vec(), Some(IndexPath::default()), window, cx)
        });
        let editor = cx.new(|cx| EditorState::new(window, cx).soft_wrap(true));
        let graphql = cx.new(|cx| GraphQlEditor::new(model, window, cx));
        let form = cx.new(|cx| KvTable::new("form-table", ("Name", "Value"), window, cx));
        let parts = cx.new(|cx| PartsTable::new(window, cx));
        let file = cx.new(|cx| InputState::new(window, cx).placeholder("Path to a file"));
        let subscriptions = vec![
            cx.subscribe_in(&kind, window, |this, _, event, window, cx| {
                let SelectEvent::Confirm(Some(kind)) = event else {
                    return;
                };
                this.choose_kind(kind, window, cx);
            }),
            cx.subscribe_in(&editor, window, |this, editor, event, _, cx| {
                if let InputEvent::Change = event {
                    let text = editor.read(cx).value().to_string();
                    let body = match this.body {
                        Body::Json(_) => Body::Json(text),
                        Body::Xml(_) => Body::Xml(text),
                        _ => Body::Text(text),
                    };
                    this.emit(body, cx);
                }
            }),
            cx.subscribe(&graphql, |this, _, value: &GraphQl, cx| {
                this.emit(Body::GraphQl(Box::new(value.clone())), cx)
            }),
            cx.subscribe(&form, |this, _, fields: &Vec<KeyValue>, cx| {
                this.emit(Body::FormUrlEncoded(fields.clone()), cx)
            }),
            cx.subscribe(&parts, |this, _, parts: &Vec<Part>, cx| {
                this.emit(Body::Multipart(parts.clone()), cx)
            }),
            cx.subscribe_in(&file, window, |this, file, event, _, cx| {
                if let InputEvent::Change = event {
                    let path = PathBuf::from(file.read(cx).value().to_string());
                    this.emit(Body::File(path), cx);
                }
            }),
        ];
        BodyEditor {
            kind,
            editor,
            graphql,
            form,
            parts,
            file,
            body: Body::None,
            root: None,
            _subscriptions: subscriptions,
        }
    }

    /// The body the editor holds.
    pub fn body(&self) -> &Body {
        &self.body
    }

    /// The type the select shows.
    pub fn kind_name(&self, cx: &App) -> Option<String> {
        self.kind.read(cx).selected_value().map(|k| k.to_string())
    }

    /// The text of the json, text or xml editor.
    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }

    pub fn graphql(&self) -> &Entity<GraphQlEditor> {
        &self.graphql
    }

    pub fn form(&self) -> &Entity<KvTable> {
        &self.form
    }

    /// The root of the shown tab's collection.
    pub fn set_root(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        self.parts.update(cx, |t, _| t.root = root.clone());
        self.root = root;
    }

    /// Show `body`. Emits nothing.
    pub fn set_body(&mut self, body: &Body, window: &mut Window, cx: &mut Context<Self>) {
        self.body = body.clone();
        let kind = body_kind(body);
        self.kind
            .update(cx, |s, cx| s.set_selected_value(&kind, window, cx));
        match body {
            Body::None => {}
            Body::Json(text) | Body::Text(text) | Body::Xml(text) => {
                // No XML grammar ships with gpui-kit, so xml is plain text.
                let language = if kind == "json" { "json" } else { "plain" };
                self.editor.update(cx, |s, cx| {
                    s.set_highlighter(language, cx);
                    s.set_value(text.clone(), window, cx);
                });
            }
            Body::GraphQl(value) => self
                .graphql
                .update(cx, |e, cx| e.set_value(value, window, cx)),
            Body::FormUrlEncoded(fields) => self
                .form
                .update(cx, |t, cx| t.set_entries(fields, window, cx)),
            Body::Multipart(parts) => self
                .parts
                .update(cx, |t, cx| t.set_parts(parts, window, cx)),
            Body::File(path) => {
                let path = path.to_string_lossy().into_owned();
                self.file.update(cx, |s, cx| s.set_value(path, window, cx));
            }
        }
        cx.notify();
    }

    /// Switch to type `kind` with an empty body, keeping nothing of the old
    /// one. Picking the current type changes nothing.
    pub fn choose_kind(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) {
        if kind == body_kind(&self.body) {
            return;
        }
        let body = empty_body(kind);
        self.set_body(&body, window, cx);
        cx.emit(body);
    }

    fn emit(&mut self, body: Body, cx: &mut Context<Self>) {
        if body != self.body {
            self.body = body.clone();
            cx.emit(body);
        }
    }

    fn pick_body_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        pick_file(self.root.clone(), window, cx, |this, path, window, cx| {
            let text = path.to_string_lossy().into_owned();
            this.file.update(cx, |s, cx| s.set_value(text, window, cx));
            this.emit(Body::File(path), cx);
        });
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.body {
            Body::None => div()
                .id("body-none")
                .aria_label("No body")
                .test_support()
                .text_color(cx.theme().muted_foreground)
                .child("No body")
                .into_any_element(),
            Body::Json(_) | Body::Text(_) | Body::Xml(_) => div()
                .id("body-editor")
                .h(px(320.))
                .child(Editor::new(&self.editor).h_full())
                .into_any_element(),
            Body::GraphQl(_) => self.graphql.clone().into_any_element(),
            Body::FormUrlEncoded(_) => self.form.clone().into_any_element(),
            Body::Multipart(_) => self.parts.clone().into_any_element(),
            Body::File(_) => h_flex()
                .gap_2()
                .child(div().flex_1().child(Input::new(&self.file).small()))
                .child(div().id("body-file-pick").test_support().child(
                    Button::new("button").label("Choose…").small().on_click(
                        cx.listener(|this, _, window, cx| this.pick_body_file(window, cx)),
                    ),
                ))
                .into_any_element(),
        }
    }
}

impl Render for BodyEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("body")
            .gap_2()
            .child(
                div()
                    .id("body-kind")
                    .aria_label(label_of(&BODY_KINDS, body_kind(&self.body)))
                    .test_support()
                    .w(px(200.))
                    .child(Select::new(&self.kind).small()),
            )
            .child(self.render_content(cx))
    }
}

/// Multipart rows: enabled, name, a Text|File toggle, and the text value or
/// the file path with a picker. Like [`KvTable`], it ends with a blank row and
/// emits its parts on every change.
pub struct PartsTable {
    rows: Vec<PartRow>,
    parts: Vec<Part>,
    root: Option<PathBuf>,
}

struct PartRow {
    enabled: bool,
    file: bool,
    name: Entity<InputState>,
    value: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Vec<Part>> for PartsTable {}

impl PartsTable {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut table = PartsTable {
            rows: Vec::new(),
            parts: Vec::new(),
            root: None,
        };
        table.push_row(None, window, cx);
        table
    }

    fn set_parts(&mut self, parts: &[Part], window: &mut Window, cx: &mut Context<Self>) {
        self.rows.clear();
        for part in parts {
            self.push_row(Some(part), window, cx);
        }
        self.push_row(None, window, cx);
        self.parts = parts.to_vec();
        cx.notify();
    }

    fn push_row(&mut self, part: Option<&Part>, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let value = cx.new(|cx| InputState::new(window, cx).placeholder("Value"));
        let mut file = false;
        if let Some(part) = part {
            let text = match &part.value {
                PartValue::Text(text) => text.clone(),
                PartValue::File(path) => {
                    file = true;
                    path.to_string_lossy().into_owned()
                }
            };
            name.update(cx, |s, cx| s.set_value(part.name.clone(), window, cx));
            value.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        let subscriptions = [
            cx.subscribe_in(&name, window, on_row_input::<Self>),
            cx.subscribe_in(&value, window, on_row_input::<Self>),
        ];
        self.rows.push(PartRow {
            enabled: part.is_none_or(|p| p.enabled),
            file,
            name,
            value,
            _subscriptions: subscriptions,
        });
    }

    /// Flip row `ix` between text and file; the old value means nothing in
    /// the new mode, so it is cleared.
    fn toggle_file(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(ix) else {
            return;
        };
        row.file = !row.file;
        row.value.update(cx, |s, cx| s.set_value("", window, cx));
        self.changed(cx);
    }

    fn pick(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        pick_file(
            self.root.clone(),
            window,
            cx,
            move |this, path, window, cx| {
                let Some(row) = this.rows.get(ix) else {
                    return;
                };
                let text = path.to_string_lossy().into_owned();
                row.value.update(cx, |s, cx| s.set_value(text, window, cx));
                if ix + 1 == this.rows.len() {
                    this.push_row(None, window, cx);
                }
                this.changed(cx);
            },
        );
    }
}

impl BlankRowTable for PartsTable {
    fn last_inputs(&self) -> [&Entity<InputState>; 2] {
        let last = self.rows.last().expect("there is always a blank row");
        [&last.name, &last.value]
    }

    fn push_blank_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.push_row(None, window, cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        let parts: Vec<Part> = self
            .rows
            .iter()
            .filter(|r| !all_empty(&[&r.name, &r.value], cx))
            .map(|r| {
                let text = r.value.read(cx).value().to_string();
                Part {
                    name: r.name.read(cx).value().to_string(),
                    value: if r.file {
                        PartValue::File(PathBuf::from(text))
                    } else {
                        PartValue::Text(text)
                    },
                    enabled: r.enabled,
                }
            })
            .collect();
        if parts != self.parts {
            self.parts = parts.clone();
            cx.emit(parts);
        }
        cx.notify();
    }
}

impl Render for PartsTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let last = self.rows.len() - 1;
        let rows: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .map(|(ix, row)| {
                h_flex()
                    .gap_2()
                    .child(enabled_box(
                        "part-enabled",
                        ix,
                        row.enabled,
                        cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(row) = this.rows.get_mut(ix) {
                                row.enabled = *checked;
                                this.changed(cx);
                            }
                        }),
                    ))
                    .child(
                        div()
                            .id(("part-name", ix))
                            .test_support()
                            .flex_1()
                            .child(Input::new(&row.name).small()),
                    )
                    .child(
                        div()
                            .id(("part-kind", ix))
                            .aria_label(if row.file { "File" } else { "Text" })
                            .test_support()
                            .child(
                                Button::new("button")
                                    .label(if row.file { "File" } else { "Text" })
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toggle_file(ix, window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id(("part-value", ix))
                            .test_support()
                            .flex_1()
                            .child(Input::new(&row.value).small()),
                    )
                    .when(row.file, |el| {
                        el.child(
                            div()
                                .id(("part-pick", ix))
                                .aria_label("Choose file")
                                .test_support()
                                .child(Button::new("button").label("Choose…").small().on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.pick(ix, window, cx)
                                    }),
                                )),
                        )
                    })
                    .child(delete_button(
                        "part-delete",
                        ix,
                        ix == last,
                        cx.listener(move |this, _, _, cx| {
                            if ix < last {
                                this.rows.remove(ix);
                                this.changed(cx);
                            }
                        }),
                    ))
            })
            .collect();
        v_flex()
            .id("parts-table")
            .test_support()
            .gap_1()
            .children(rows)
    }
}
