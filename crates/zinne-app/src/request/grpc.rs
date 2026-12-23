//! What a gRPC request calls: the method, chosen from the services its
//! server or its `.proto` files describe. A server is asked when a button is
//! pressed or a call needs it; an answer from earlier is read back from disk.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use tokio::task::AbortHandle;
use zinne_core::model::Grpc;
use zinne_workspace::graphql::EndpointError;
use zinne_workspace::grpc::{
    CallKind, GrpcMethod, GrpcService, GrpcServices, GrpcSource, grpc_schema_generation,
};
use zinne_workspace::workspace::TabId;

use super::body::collection_relative;
use super::graphql_schema::age_text;
use crate::model::{RunnerGlobal, WorkspaceModel};
use crate::ui::buttons::icon_button;

/// The menu of methods is at most this tall.
const MENU_HEIGHT: f32 = 420.;

#[derive(Clone, Debug, PartialEq)]
pub enum GrpcEvent {
    Changed(Grpc),
    /// Start a message from this example. With `only_untouched`, one that
    /// someone wrote stays.
    Example {
        json: String,
        only_untouched: bool,
    },
}

/// What is known of one source.
#[derive(Default)]
struct Known {
    services: Option<GrpcServices>,
    list: Vec<GrpcService>,
    /// Why the last fetch, or reading the files, failed.
    error: Option<String>,
}

impl Known {
    fn set(&mut self, result: Result<GrpcServices, String>) {
        match result {
            Ok(services) => {
                self.list = services.schema.services();
                self.services = Some(services);
                self.error = None;
            }
            // What was known before is still worth having.
            Err(e) => self.error = Some(e),
        }
    }
}

/// A fetch in flight. Dropping it cancels it.
struct Fetch {
    /// The tab it is sent as; closing that tab cancels it.
    tab: TabId,
    abort: AbortHandle,
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

pub struct GrpcEditor {
    model: Entity<WorkspaceModel>,
    /// The draft's, as last shown or changed.
    grpc: Grpc,
    method: Entity<InputState>,
    /// The active tab's source; `None` when it isn't a gRPC request.
    shown: Option<(TabId, Result<GrpcSource, EndpointError>)>,
    known: HashMap<GrpcSource, Known>,
    /// Sources being read off the disk.
    reading: HashSet<GrpcSource>,
    fetches: HashMap<GrpcSource, Fetch>,
    /// When the calls' findings were last looked at.
    generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<GrpcEvent> for GrpcEditor {}

impl GrpcEditor {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let method = cx.new(|cx| InputState::new(window, cx).placeholder("package.Service/Method"));
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| this.sync(cx)),
            cx.subscribe_in(&method, window, |this, method, event, _, cx| {
                if let InputEvent::Change = event {
                    let method = method.read(cx).value().trim().to_string();
                    this.edit(cx, |g| g.method = method);
                }
            }),
        ];
        let mut editor = GrpcEditor {
            model,
            grpc: Grpc::default(),
            method,
            shown: None,
            known: HashMap::new(),
            reading: HashSet::new(),
            fetches: HashMap::new(),
            generation: 0,
            _subscriptions: subscriptions,
        };
        editor.sync(cx);
        editor
    }

    pub fn grpc(&self) -> &Grpc {
        &self.grpc
    }

    /// Show `grpc`. Emits nothing.
    pub fn set(&mut self, grpc: &Grpc, window: &mut Window, cx: &mut Context<Self>) {
        self.grpc = grpc.clone();
        let method = grpc.method.clone();
        self.method
            .update(cx, |s, cx| s.set_value(method, window, cx));
        self.tell_kind(cx);
        cx.notify();
    }

    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Grpc)) {
        let before = self.grpc.clone();
        f(&mut self.grpc);
        if self.grpc != before {
            cx.emit(GrpcEvent::Changed(self.grpc.clone()));
            self.tell_kind(cx);
            cx.notify();
        }
    }

    fn source(&self) -> Option<&GrpcSource> {
        self.shown.as_ref()?.1.as_ref().ok()
    }

    fn here(&self) -> Option<&Known> {
        self.known.get(self.source()?)
    }

    /// The services to choose from.
    pub fn services(&self) -> &[GrpcService] {
        self.here().map_or(&[], |k| &k.list)
    }

    /// The chosen method, when it is known.
    pub fn chosen(&self) -> Option<GrpcMethod> {
        let services = self.here()?.services.as_ref()?;
        services.schema.method(&self.grpc.method).ok()
    }

    /// Let the rest of the window know what kind of call this is.
    fn tell_kind(&mut self, cx: &mut Context<Self>) {
        let Some((tab, _)) = self.shown else {
            return;
        };
        let kind = self.chosen().map(|m| m.kind());
        let told = self.model.read(cx).ws.tab(tab).map(|t| t.ws.call);
        if told.is_some_and(|told| told != kind) {
            // Later: this may be running in an update of the model.
            let model = self.model.clone();
            cx.defer(move |cx| {
                model.update(cx, |m, cx| {
                    m.ws.ws_set_call(tab, kind);
                    cx.notify();
                })
            });
        }
    }

    /// Follow the active tab, its URL and files and the active environment.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        self.fetches.retain(|_, f| ws.tab(f.tab).is_some());
        let shown = ws
            .active_tab()
            .and_then(|tab| Some((tab, ws.grpc_source(tab)?)));
        let changed = shown != self.shown;
        if changed {
            self.shown = shown;
            cx.notify();
        }
        let Some(source) = self.source().cloned() else {
            return;
        };
        // A call may have asked the server meanwhile.
        let generation = grpc_schema_generation();
        if changed || generation != self.generation {
            self.generation = generation;
            self.adopt(&source, cx);
        }
        // Files may have changed since they were last looked at.
        let stale = changed && source.is_files();
        if (stale || !self.known.contains_key(&source)) && self.reading.insert(source.clone()) {
            self.read(source, cx);
        }
        self.tell_kind(cx);
    }

    /// Take over what the server told a call, and keep it for next time.
    fn adopt(&mut self, source: &GrpcSource, cx: &mut Context<Self>) {
        let Some(found) = source.known() else {
            return;
        };
        let known = self.known.entry(source.clone()).or_default();
        let same = known
            .services
            .as_ref()
            .is_some_and(|k| std::sync::Arc::ptr_eq(&k.schema, &found.schema));
        if same {
            return;
        }
        let schema = found.schema.clone();
        known.set(Ok(found));
        let source = source.clone();
        cx.background_spawn(async move {
            // Without it, the server is asked again next time.
            let _ = source.save(&schema);
        })
        .detach();
        cx.notify();
    }

    /// Read the source off the disk, off the UI thread.
    fn read(&mut self, source: GrpcSource, cx: &mut Context<Self>) {
        let from = source.clone();
        let read = cx.background_spawn(async move { from.load() });
        cx.spawn(async move |this, cx| {
            let found = read.await;
            this.update(cx, |this, cx| {
                this.reading.remove(&source);
                let newer = this
                    .known
                    .get(&source)
                    .is_some_and(|k| k.services.is_some());
                let files = source.is_files();
                let known = this.known.entry(source).or_default();
                if let Some(found) = found
                    && (files || !newer)
                {
                    known.set(found);
                }
                this.tell_kind(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fetching(&self) -> bool {
        self.source().is_some_and(|s| self.fetches.contains_key(s))
    }

    fn fetch_or_cancel(&mut self, cx: &mut Context<Self>) {
        let running = self.source().cloned();
        if running.and_then(|s| self.fetches.remove(&s)).is_some() {
            cx.notify();
        } else {
            self.fetch(cx);
        }
    }

    /// Ask the shown server for its services, or read the files again.
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some((tab, Ok(source))) = self.shown.clone() else {
            return;
        };
        if self.fetches.contains_key(&source) {
            return;
        }
        if source.is_files() {
            if self.reading.insert(source.clone()) {
                self.read(source, cx);
            }
            return;
        }
        let rt = cx.try_global::<RunnerGlobal>().map(|r| r.0.handle());
        let started = rt.and_then(|rt| self.model.read(cx).ws.fetch_grpc(tab, &rt));
        let Some((source, join)) = started else {
            let known = self.known.entry(source).or_default();
            known.error = Some("The HTTP runtime is not running".into());
            cx.notify();
            return;
        };
        if let Some(known) = self.known.get_mut(&source) {
            known.error = None;
        }
        let abort = join.abort_handle();
        self.fetches.insert(source.clone(), Fetch { tab, abort });
        cx.notify();
        cx.spawn(async move |this, cx| {
            // A cancelled fetch has already been removed, or replaced.
            let Ok(result) = join.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.fetches.remove(&source);
                let result = result.map_err(|e| format!("Couldn't ask the server: {e}"));
                this.known.entry(source).or_default().set(result);
                this.tell_kind(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Call `method` from now on. A message nobody has written yet becomes
    /// an example of what it takes.
    pub fn choose(&mut self, method: String, window: &mut Window, cx: &mut Context<Self>) {
        self.method
            .update(cx, |s, cx| s.set_value(method.clone(), window, cx));
        self.edit(cx, |g| g.method = method);
        self.example(true, cx);
    }

    fn example(&mut self, only_untouched: bool, cx: &mut Context<Self>) {
        if let Some(method) = self.chosen() {
            cx.emit(GrpcEvent::Example {
                json: method.example(),
                only_untouched,
            });
        }
    }

    /// Ask for `.proto` files, or for folders to look for imports in.
    fn pick(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Add".into()),
        });
        let tab = self.shown.as_ref().map(|(tab, _)| *tab);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                // Another request may be shown by now.
                if this.shown.as_ref().map(|(tab, _)| *tab) == tab {
                    this.add(folders, paths, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Add `paths` to the request's files or import folders, relative to the
    /// collection when they are inside it.
    pub fn add(
        &mut self,
        folders: bool,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = &self.model.read(cx).ws;
        let root = ws
            .active_tab()
            .and_then(|t| ws.collection(ws.tab(t)?.collection))
            .map(|c| c.collection.root.clone());
        let mut outside = Vec::new();
        let mut stored = Vec::new();
        for path in paths {
            let inside = root.as_ref().and_then(|root| {
                if *root == path {
                    return Some(PathBuf::from("."));
                }
                collection_relative(root, &path)
            });
            if inside.is_none() {
                outside.push(file_name(&path));
            }
            stored.push(inside.unwrap_or(path).to_string_lossy().into_owned());
        }
        if !outside.is_empty() {
            let (names, verb) = (
                outside.join(", "),
                if outside.len() == 1 { "is" } else { "are" },
            );
            let message = format!("{names} {verb} outside the collection; teammates won't have it");
            window.push_notification(Notification::warning(message), cx);
        }
        self.edit(cx, |g| {
            let list = match folders {
                true => &mut g.import_paths,
                false => &mut g.protos,
            };
            for path in stored {
                if !list.contains(&path) {
                    list.push(path);
                }
            }
        });
    }

    /// Ask the server for its services instead of reading files.
    pub fn use_reflection(&mut self, cx: &mut Context<Self>) {
        self.edit(cx, |g| {
            g.protos.clear();
            g.import_paths.clear();
        });
    }

    /// The first line's text, and the error under it.
    pub fn status(&self) -> (String, Option<String>) {
        let source = match &self.shown {
            None => return (String::new(), None),
            Some((_, Err(e))) => return (e.to_string(), None),
            Some((_, Ok(source))) => source,
        };
        if self.fetching() {
            return ("Asking the server…".into(), None);
        }
        let Some(known) = self.known.get(source) else {
            return ("Reading services…".into(), None);
        };
        let Some(services) = &known.services else {
            let none = match source.is_files() {
                true => "No services",
                false => "Services not known yet",
            };
            return (none.into(), known.error.clone());
        };
        let count = match known.list.len() {
            1 => "1 service".to_string(),
            n => format!("{n} services"),
        };
        let from = match (source, services.fetched_at) {
            (GrpcSource::Files { protos, .. }, _) => match protos.as_slice() {
                [one] => format!("from {}", file_name(one)),
                more => format!("from {} files", more.len()),
            },
            (_, None) => "from the server".into(),
            (_, Some(at)) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                format!("from the server, {}", age_text(now.saturating_sub(at)))
            }
        };
        (format!("{count} · {from}"), known.error.clone())
    }

    /// What is known of the chosen method, e.g.
    /// `Unary · Word → Reply`.
    pub fn method_text(&self) -> Option<String> {
        if self.grpc.method.is_empty() || self.services().is_empty() {
            return None;
        }
        let Some(method) = self.chosen() else {
            return Some("The services don't have this method".into());
        };
        let short = |name: String| name.rsplit('.').next().unwrap_or(&name).to_string();
        let many = |yes| if yes { "stream of " } else { "" };
        let kind = method.kind();
        Some(format!(
            "{} · {}{} → {}{}",
            kind.label(),
            many(kind.client_streams()),
            short(method.input()),
            many(kind.server_streams()),
            short(method.output()),
        ))
    }

    fn render_source(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (status, error) = self.status();
        let status = SharedString::from(status);
        let files = !self.grpc.protos.is_empty();
        let label = match (self.fetching(), files, self.services().is_empty()) {
            (true, ..) => "Cancel",
            (_, true, _) => "Reload Files",
            (_, _, true) => "Fetch Services",
            _ => "Refresh Services",
        };
        let editor = cx.entity();
        let more = icon_button("button", IconName::Ellipsis, "Where Services Come From")
            .dropdown_menu(move |menu, _, _| {
                let (server, protos, folders) = (editor.clone(), editor.clone(), editor.clone());
                menu.item(
                    PopupMenuItem::new("Ask the Server (Reflection)")
                        .checked(!files)
                        .on_click(move |_, _, cx| server.update(cx, |e, cx| e.use_reflection(cx))),
                )
                .item(
                    PopupMenuItem::new("Add .proto Files…").on_click(move |_, window, cx| {
                        protos.update(cx, |e, cx| e.pick(false, window, cx))
                    }),
                )
                .item(
                    PopupMenuItem::new("Add Import Folders…")
                        .disabled(!files)
                        .on_click(move |_, window, cx| {
                            folders.update(cx, |e, cx| e.pick(true, window, cx))
                        }),
                )
            });
        let theme = cx.theme();
        v_flex()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("grpc-status")
                            .aria_label(status.clone())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(status),
                    )
                    .child(
                        div()
                            .id("grpc-fetch")
                            .aria_label(label)
                            .test_support()
                            .flex_none()
                            .child(
                                Button::new("button")
                                    .label(label)
                                    .small()
                                    .disabled(self.source().is_none())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.fetch_or_cancel(cx)),
                                    ),
                            ),
                    )
                    .child(div().id("grpc-more").test_support().flex_none().child(more)),
            )
            .children(error.map(|error| {
                let error = SharedString::from(error);
                div()
                    .id("grpc-error")
                    .aria_label(error.clone())
                    .test_support()
                    .text_color(theme.danger)
                    .child(error)
            }))
    }

    /// The `.proto` files and import folders, each with a remove button.
    fn render_paths(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.grpc.protos.is_empty() && self.grpc.import_paths.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let files = self.grpc.protos.iter().map(|p| (false, p));
        let folders = self.grpc.import_paths.iter().map(|p| (true, p));
        let chips: Vec<_> = files
            .chain(folders)
            .enumerate()
            .map(|(ix, (folder, path))| {
                let label = match folder {
                    true => format!("imports: {path}"),
                    false => path.clone(),
                };
                let path = path.clone();
                h_flex()
                    .id(("grpc-path", ix))
                    .aria_label(SharedString::from(label.clone()))
                    .test_support()
                    .max_w_full()
                    .gap_1()
                    .pl_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(muted)
                    .child(div().min_w_0().truncate().child(label))
                    .child(
                        div()
                            .id(("grpc-path-remove", ix))
                            .test_support()
                            .flex_none()
                            .child(icon_button("button", IconName::Close, "Remove").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.edit(cx, |g| {
                                        let list = match folder {
                                            true => &mut g.import_paths,
                                            false => &mut g.protos,
                                        };
                                        list.retain(|p| *p != path);
                                    })
                                }),
                            )),
                    )
            })
            .collect();
        Some(
            h_flex()
                .flex_wrap()
                .gap_1()
                .children(chips)
                .into_any_element(),
        )
    }

    fn render_method(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let services = self.services().to_vec();
        let chosen = self.grpc.method.clone();
        let editor = cx.entity();
        let menu = Button::new("button")
            .icon(IconName::ChevronDown)
            .small()
            .tooltip("Choose a Method")
            .accessibility_label("Choose a Method")
            .disabled(services.is_empty())
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.scrollable(true).max_h(px(MENU_HEIGHT));
                for service in &services {
                    menu = menu.label(service.name.clone());
                    for (name, kind) in &service.methods {
                        let method = format!("{}/{name}", service.name);
                        let label = match kind {
                            CallKind::Unary => name.clone(),
                            kind => format!("{name} · {}", kind.label()),
                        };
                        let editor = editor.clone();
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .checked(method == chosen)
                                .on_click(move |_, window, cx| {
                                    let method = method.clone();
                                    editor.update(cx, |e, cx| e.choose(method, window, cx))
                                }),
                        );
                    }
                }
                menu
            });
        h_flex()
            .gap_2()
            .child(
                div()
                    .id("grpc-method")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.method).small()),
            )
            .child(
                div()
                    .id("grpc-method-menu")
                    .test_support()
                    .flex_none()
                    .child(menu),
            )
    }
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

impl Render for GrpcEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let about = self.method_text().map(SharedString::from);
        let known = self.chosen().is_some();
        let theme = cx.theme();
        let color = if known {
            theme.muted_foreground
        } else {
            theme.warning
        };
        v_flex()
            .id("grpc")
            .test_support()
            .gap_2()
            .child(self.render_source(cx))
            .children(self.render_paths(cx))
            .child(self.render_method(cx))
            .when_some(about, |el, about| {
                el.child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(
                            div()
                                .id("grpc-about")
                                .aria_label(about.clone())
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .text_color(color)
                                .child(about),
                        )
                        .when(known, |el| {
                            el.child(
                                div().id("grpc-example").test_support().flex_none().child(
                                    Button::new("button")
                                        .label("Replace with Example")
                                        .small()
                                        .tooltip("Every field the message can have")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.example(false, cx)),
                                        ),
                                ),
                            )
                        }),
                )
            })
    }
}
