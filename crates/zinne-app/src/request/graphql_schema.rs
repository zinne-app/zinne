//! The schema line of a GraphQL body: what is known of the endpoint's
//! schema, and the button that fetches it. Nothing is sent until it is
//! pressed; a schema fetched earlier is read back from disk.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, Window, div,
};
use tokio::task::AbortHandle;
use zinne_workspace::graphql::{CachedSchema, EndpointError, SchemaKey};
use zinne_workspace::workspace::TabId;

use crate::model::{RunnerGlobal, WorkspaceModel};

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
        } else {
            self.fetch(cx);
        }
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
                let known = this.known.entry(key).or_default();
                match result {
                    Ok(fetched) => {
                        known.schema = Some(Arc::new(fetched.cached));
                        known.error = fetched
                            .save_error
                            .map(|e| format!("Couldn't keep the schema for next time: {e}"));
                    }
                    // The schema fetched before is still worth having.
                    Err(e) => known.error = Some(fetch_failed(&e)),
                }
                cx.notify();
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

/// How long ago, e.g. `5 min ago`.
fn age_text(seconds: u64) -> String {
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
        } else if self.schema().is_some() {
            "Refresh schema"
        } else {
            "Fetch schema"
        };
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
