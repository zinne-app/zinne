//! The schema line of a GraphQL body: what is known of the endpoint's
//! schema, and the button that fetches it or reads it from a file. Nothing
//! is sent until it is pressed; a schema from earlier is read back from disk.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _,
};
use tokio::task::AbortHandle;
use zinne_workspace::graphql::{CachedSchema, EndpointError, FetchedSchema, SchemaKey};
use zinne_workspace::workspace::TabId;

use super::schema_browser::SchemaBrowser;
use crate::model::{RunnerGlobal, WorkspaceModel};
use crate::ui::buttons::icon_button;

/// What is known of one endpoint.
#[derive(Default)]
struct Known {
    schema: Option<Arc<CachedSchema>>,
    /// The last fetch's failure, or why its schema wasn't kept on disk.
    /// Cleared by the next fetch.
    error: Option<String>,
}

/// A fetch in flight. Dropping it cancels the send.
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

pub struct SchemaBar {
    model: Entity<WorkspaceModel>,
    /// The active tab's endpoint; `None` when its body isn't GraphQL.
    shown: Option<(TabId, Result<SchemaKey, EndpointError>)>,
    /// Endpoints whose file has been looked for, by any tab.
    known: HashMap<SchemaKey, Known>,
    /// Endpoints whose file is being read.
    reading: HashSet<SchemaKey>,
    fetches: HashMap<SchemaKey, Fetch>,
    _subscription: Subscription,
}

impl SchemaBar {
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&model, |this, _, cx| this.sync(cx));
        let mut bar = SchemaBar {
            model,
            shown: None,
            known: HashMap::new(),
            reading: HashSet::new(),
            fetches: HashMap::new(),
            _subscription: subscription,
        };
        bar.sync(cx);
        bar
    }

    fn key(&self) -> Option<&SchemaKey> {
        self.shown.as_ref()?.1.as_ref().ok()
    }

    /// The shown endpoint's schema.
    pub fn schema(&self) -> Option<Arc<CachedSchema>> {
        self.known.get(self.key()?)?.schema.clone()
    }

    /// Follow the active tab, its URL and the active environment.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        self.fetches.retain(|_, f| ws.tab(f.tab).is_some());
        let shown = ws
            .active_tab()
            .and_then(|tab| Some((tab, ws.schema_key(tab)?)));
        if shown != self.shown {
            self.shown = shown;
            cx.notify();
        }
        if let Some(key) = self.key().cloned()
            && !self.known.contains_key(&key)
            && self.reading.insert(key.clone())
        {
            self.read(key, cx);
        }
    }

    /// Read the endpoint's file off the UI thread.
    fn read(&mut self, key: SchemaKey, cx: &mut Context<Self>) {
        let from = key.clone();
        let read = cx.background_spawn(async move { from.load() });
        cx.spawn(async move |this, cx| {
            let schema = read.await.map(Arc::new);
            this.update(cx, |this, cx| {
                this.reading.remove(&key);
                // A fetch that finished meanwhile is newer.
                this.known.entry(key).or_insert(Known {
                    schema,
                    error: None,
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fetch_or_cancel(&mut self, cx: &mut Context<Self>) {
        let running = self.key().cloned().and_then(|k| self.fetches.remove(&k));
        if running.is_some() {
            cx.notify();
        } else if let Some(file) = self.schema().and_then(|s| s.file.clone()) {
            self.use_file(file, cx);
        } else {
            self.fetch(cx);
        }
    }

    /// Ask for a schema file for the shown endpoint.
    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.key().cloned() else {
            return;
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                this.update(cx, |this, cx| this.use_file_for(key, path, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Use the schema in `path` for the shown endpoint.
    pub fn use_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(key) = self.key().cloned() {
            self.use_file_for(key, path, cx);
        }
    }

    fn use_file_for(&mut self, key: SchemaKey, path: PathBuf, cx: &mut Context<Self>) {
        // The file was chosen later.
        self.fetches.remove(&key);
        let (from, file) = (key.clone(), path.clone());
        let read = cx.background_spawn(async move { from.use_file(&file) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let result = result.map_err(|e| format!("Couldn't use {}: {e}", file_name(&path)));
                this.show(key, result, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Show what a fetch or a file gave. An error is the whole message.
    fn show(
        &mut self,
        key: SchemaKey,
        result: Result<FetchedSchema, String>,
        cx: &mut Context<Self>,
    ) {
        let known = self.known.entry(key).or_default();
        match result {
            Ok(fetched) => {
                known.schema = Some(Arc::new(fetched.cached));
                known.error = fetched
                    .save_error
                    .map(|e| format!("Couldn't keep the schema for next time: {e}"));
            }
            // The schema from before is still worth having.
            Err(e) => known.error = Some(e),
        }
        cx.notify();
    }

    /// Fetch the shown endpoint's schema, unless a fetch is running.
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some((tab, Ok(key))) = self.shown.clone() else {
            return;
        };
        if self.fetches.contains_key(&key) {
            return;
        }
        let rt = cx.try_global::<RunnerGlobal>().map(|r| r.0.handle());
        let started = rt.and_then(|rt| self.model.read(cx).ws.fetch_schema(tab, &rt));
        let Some((key, join)) = started else {
            self.known.entry(key).or_default().error =
                Some(fetch_failed("the HTTP runtime is not running"));
            cx.notify();
            return;
        };
        if let Some(known) = self.known.get_mut(&key) {
            known.error = None;
        }
        let abort = join.abort_handle();
        self.fetches.insert(key.clone(), Fetch { tab, abort });
        cx.notify();
        cx.spawn(async move |this, cx| {
            // A cancelled fetch has already been removed, or replaced.
            let Ok(result) = join.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.fetches.remove(&key);
                this.show(key, result.map_err(|e| fetch_failed(&e)), cx);
            })
            .ok();
        })
        .detach();
    }

    fn fetching(&self) -> bool {
        self.key().is_some_and(|k| self.fetches.contains_key(k))
    }

    /// The line's text, and the error under it.
    fn status(&self) -> (String, Option<String>) {
        let key = match &self.shown {
            None => return (String::new(), None),
            Some((_, Err(e))) => return (e.to_string(), None),
            Some((_, Ok(key))) => key,
        };
        if self.fetching() {
            return ("Fetching schema…".into(), None);
        }
        let Some(known) = self.known.get(key) else {
            return ("Reading schema…".into(), None);
        };
        let text = match &known.schema {
            Some(cached) => {
                let types = cached.schema.types.len();
                if let Some(file) = &cached.file {
                    let text = format!("Schema: {types} types · from {}", file_name(file));
                    return (text, known.error.clone());
                }
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let age = age_text(now.saturating_sub(cached.fetched_at));
                format!("Schema: {types} types · fetched {age}")
            }
            None => "No schema".into(),
        };
        (text, known.error.clone())
    }
}

fn fetch_failed(why: &str) -> String {
    format!("Couldn't fetch the schema: {why}")
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// How long ago, e.g. `5 min ago`.
pub(super) fn age_text(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => match seconds / 86_400 {
            1 => "yesterday".into(),
            days => format!("{days} days ago"),
        },
    }
}

impl Render for SchemaBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (status, error) = self.status();
        let status = SharedString::from(status);
        let error = error.map(SharedString::from);
        let label = if self.fetching() {
            "Cancel"
        } else {
            match self.schema() {
                Some(s) if s.file.is_some() => "Reload file",
                Some(_) => "Refresh schema",
                None => "Fetch schema",
            }
        };
        let (no_key, bar) = (self.key().is_none(), cx.entity());
        let more = icon_button("button", IconName::Ellipsis, "Schema Source")
            .disabled(no_key)
            .dropdown_menu(move |menu, _, _| {
                let (fetch, choose) = (bar.clone(), bar.clone());
                menu.item(
                    PopupMenuItem::new("Fetch from the Endpoint")
                        .on_click(move |_, _, cx| fetch.update(cx, |bar, cx| bar.fetch(cx))),
                )
                .item(
                    PopupMenuItem::new("Use a Schema File…")
                        .on_click(move |_, _, cx| choose.update(cx, |bar, cx| bar.choose_file(cx))),
                )
            });
        let theme = cx.theme();
        div()
            .id("graphql-schema")
            .test_support()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("graphql-schema-status")
                            .aria_label(status.clone())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme.muted_foreground)
                            .child(status),
                    )
                    .when_some(self.schema(), |el, schema| {
                        el.child(
                            div()
                                .id("graphql-schema-browse")
                                .test_support()
                                .flex_none()
                                .child(Button::new("button").label("Browse").small().on_click(
                                    move |_, window, cx| {
                                        SchemaBrowser::open(schema.clone(), window, cx);
                                    },
                                )),
                        )
                    })
                    .child(
                        div()
                            .id("graphql-schema-fetch")
                            .aria_label(label)
                            .test_support()
                            .flex_none()
                            .child(
                                Button::new("button")
                                    .label(label)
                                    .small()
                                    .disabled(self.key().is_none())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.fetch_or_cancel(cx)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("graphql-schema-more")
                            .test_support()
                            .flex_none()
                            .child(more),
                    ),
            )
            .children(error.map(|error| {
                div()
                    .id("graphql-schema-error")
                    .aria_label(error.clone())
                    .test_support()
                    .text_color(theme.danger)
                    .child(error)
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::age_text;

    #[test]
    fn ages() {
        for (seconds, want) in [
            (0, "just now"),
            (59, "just now"),
            (60, "1 min ago"),
            (3599, "59 min ago"),
            (7200, "2 h ago"),
            (86_400, "yesterday"),
            (3 * 86_400, "3 days ago"),
        ] {
            assert_eq!(age_text(seconds), want);
        }
    }
}
