//! The response body: formatted off the UI thread, rendered as a virtual list
//! of highlighted lines, with search, a JSONPath filter, copy and save.
//! Images are drawn instead of the lines; HTML and PDF open in the system
//! viewer.

use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use crate::response::selection::{
    BodyGeometry, BodySelectionLayer, BodyText, snap_to_chars, with_selection,
};
use crate::ui::dialog::error_note;
use bytes::Bytes;
use gpui_kit::base::{TextSelection, TextSelectionContentKey, TextSelectionHandle};
use gpui_kit::component::button::Button;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    HighlightStyle, Hsla, Image, ImageFormat, InteractiveElement as _, IntoElement, KeyBinding,
    ObjectFit, ParentElement as _, Pixels, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task,
    TestSupportExt as _, UniformListScrollHandle, Window, WindowId, actions, div, img,
    font, prelude::FluentBuilder as _, rems, uniform_list,
};
use serde_json::Value;
use zinne_workspace::body::{BodyDoc, BodyKind, Tok, format_size};
use zinne_workspace::json_filter;
use zinne_workspace::preview::{ImageType, Preview, preview_dir, preview_of, write_preview_file};

use crate::actions::FindInBody;

/// A line longer than this renders clipped, so a huge line can't stall a
/// frame. The full text is still searched, copied and saved.
pub const MAX_LINE_BYTES: usize = 2000;

const CONTEXT: &str = "ResponseBody";

/// Width of the widest line number of a `count`-line doc in the list's mono
/// font at `text_sm`, so every row's text starts at the same x.
fn gutter_width(count: usize, mono: &SharedString, window: &Window) -> Pixels {
    let digits = count.max(1).to_string().len();
    let size = rems(0.875).to_pixels(window.rem_size());
    let text = window.text_system();
    let id = text.resolve_font(&font(mono.clone()));
    let digit = text
        .advance(id, size, '0')
        .map(|a| a.width)
        .unwrap_or(size * 0.6);
    digit * digits as f32
}

actions!(rc, [SelectAllBody, CopySelection]);

/// The body's own keys, for its key context `ResponseBody`. A field inside
/// it (search, filter) keeps its own ⌘A.
pub fn key_bindings() -> Vec<KeyBinding> {
    let (all, copy) = if cfg!(target_os = "macos") {
        ("cmd-a", "cmd-c")
    } else {
        ("ctrl-a", "ctrl-c")
    };
    vec![
        KeyBinding::new(all, SelectAllBody, Some(CONTEXT)),
        // The window's own copy trims the text, which would cut the
        // indentation off a block of JSON.
        KeyBinding::new(copy, CopySelection, Some(CONTEXT)),
    ]
}

enum BodyState {
    /// No response, or one without a body to show.
    None,
    Formatting,
    Ready(Arc<BodyDoc>),
}

/// What the filter field last produced.
#[derive(Clone, Debug, PartialEq)]
enum FilterStatus {
    Matches(usize),
    /// A bad path or a body that isn't JSON; the whole body is shown.
    Error(String),
}

pub struct BodyView {
    focus: FocusHandle,
    /// The bytes as received, for Save.
    raw: Option<Bytes>,
    state: BodyState,
    /// How the body can be previewed, from its first bytes and content type.
    preview: Option<Preview>,
    /// The image drawn in place of the lines.
    image: Option<Arc<Image>>,
    filter: Entity<InputState>,
    /// The filter text the shown result is for.
    filter_query: String,
    /// The body parsed once for filtering, kept while the body is shown.
    json: Option<Arc<Value>>,
    /// The matches of the filter, shown (and searched and copied) instead
    /// of the body.
    filtered: Option<Arc<BodyDoc>>,
    filter_status: Option<FilterStatus>,
    filter_generation: u64,
    filter_task: Option<Task<()>>,
    /// Bumped by every new body, so an older build that lands late is dropped.
    build_generation: u64,
    build: Option<Task<()>>,
    search: Entity<InputState>,
    /// The query the matches are for.
    query: String,
    matches: Vec<(usize, Range<usize>)>,
    current: Option<usize>,
    search_generation: u64,
    search_task: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    /// How many rows the list built in its last frame.
    rows_built: usize,
    /// The body's part in the window text selection; its keys are byte
    /// offsets into the shown doc's text.
    selection: TextSelectionHandle,
    geometry: Rc<RefCell<BodyGeometry>>,
    window_id: WindowId,
    _subscriptions: Vec<Subscription>,
}

impl BodyView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter $.items[*].id"));
        let selection = TextSelectionHandle::new("", cx);
        let geometry = Rc::new(RefCell::new(BodyGeometry::default()));
        let weak = cx.entity().downgrade();
        selection.resolve_content_key_with(
            {
                let (weak, geometry) = (weak.clone(), geometry.clone());
                move |point, cx| {
                    let view = weak.upgrade()?;
                    let view = view.read(cx);
                    let doc = view.lines()?;
                    geometry
                        .borrow()
                        .key_at(point, doc)
                        .map(TextSelectionContentKey::new)
                }
            },
            cx,
        );
        selection.copy_with(
            {
                let weak = weak.clone();
                move |cx| {
                    weak.upgrade()
                        .and_then(|v| v.read(cx).selected_text(cx))
                        .unwrap_or_default()
                }
            },
            cx,
        );
        let focus = cx.focus_handle();
        selection.focus_with(
            {
                let focus = focus.clone();
                move |window, cx| window.focus(&focus, cx)
            },
            cx,
        );
        let repaint = selection.subscribe(
            move |_, cx| {
                weak.update(cx, |_, cx| cx.notify()).ok();
            },
            cx,
        );
        let subscriptions = vec![
            repaint,
            cx.subscribe_in(&search, window, |this, _, event, _, cx| match event {
                InputEvent::Change => {
                    // Enter can report a change too; only a new query searches.
                    if this.search.read(cx).value() != this.query {
                        this.run_search(cx)
                    }
                }
                InputEvent::PressEnter { shift, .. } => this.step(if *shift { -1 } else { 1 }, cx),
                _ => {}
            }),
            cx.subscribe_in(&filter, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change)
                    && this.filter.read(cx).value() != this.filter_query
                {
                    this.run_filter(cx)
                }
            }),
        ];
        BodyView {
            focus,
            raw: None,
            state: BodyState::None,
            preview: None,
            image: None,
            filter,
            filter_query: String::new(),
            json: None,
            filtered: None,
            filter_status: None,
            filter_generation: 0,
            filter_task: None,
            build_generation: 0,
            build: None,
            search,
            query: String::new(),
            matches: Vec::new(),
            current: None,
            search_generation: 0,
            search_task: None,
            scroll: UniformListScrollHandle::new(),
            rows_built: 0,
            selection,
            geometry,
            window_id: window.window_handle().window_id(),
            _subscriptions: subscriptions,
        }
    }

    /// Show a new body. It is formatted off the UI thread, with
    /// "Formatting…" shown meanwhile; a newer body supersedes it.
    /// A filter typed for an earlier body is applied to this one.
    pub fn set_body(&mut self, body: Bytes, content_type: Option<String>, cx: &mut Context<Self>) {
        self.reset(cx);
        self.preview = preview_of(&body, content_type.as_deref());
        if let Some(Preview::Image(kind)) = self.preview {
            self.image = Some(Arc::new(Image::from_bytes(
                image_format(kind),
                body.to_vec(),
            )));
        }
        self.raw = Some(body.clone());
        self.state = BodyState::Formatting;
        let generation = self.build_generation;
        let build =
            cx.background_spawn(async move { BodyDoc::build(&body, content_type.as_deref()) });
        self.build = Some(cx.spawn(async move |this, cx| {
            let doc = build.await;
            this.update(cx, |this, cx| {
                if this.build_generation != generation {
                    return;
                }
                this.state = BodyState::Ready(Arc::new(doc));
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                this.run_search(cx);
                this.run_filter(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Show nothing.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.reset(cx);
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.clear_selection(cx);
        self.build_generation += 1;
        self.build = None;
        self.raw = None;
        self.state = BodyState::None;
        self.preview = None;
        self.image = None;
        self.json = None;
        self.filtered = None;
        self.filter_status = None;
        self.filter_generation += 1;
        self.filter_task = None;
        self.search_generation += 1;
        self.search_task = None;
        self.matches.clear();
        self.current = None;
        cx.notify();
    }

    fn doc(&self) -> Option<&Arc<BodyDoc>> {
        match &self.state {
            BodyState::Ready(doc) => Some(doc),
            _ => None,
        }
    }

    /// A doc with lines to list: the filter's matches, or the body when it
    /// is JSON or text and not drawn as an image.
    fn lines(&self) -> Option<&Arc<BodyDoc>> {
        if self.image.is_some() {
            return None;
        }
        self.filtered.as_ref().or_else(|| {
            self.doc()
                .filter(|d| matches!(d.kind(), BodyKind::Json | BodyKind::Text))
        })
    }

    /// A JSON body, which the filter field is offered for.
    fn filterable(&self) -> bool {
        self.doc().is_some_and(|d| d.kind() == BodyKind::Json)
    }

    /// The image caption, `PNG image · 12.0 KB`, when the body is drawn as one.
    pub fn image_caption(&self) -> Option<String> {
        let Some(Preview::Image(kind)) = self.preview else {
            return None;
        };
        let size = self.raw.as_ref().map_or(0, Bytes::len);
        Some(format!("{} image · {}", kind.name(), format_size(size)))
    }

    /// `3 matches`, `1 match` or the filter's error.
    pub fn filter_label(&self) -> Option<String> {
        match self.filter_status.as_ref()? {
            FilterStatus::Matches(1) => Some("1 match".to_string()),
            FilterStatus::Matches(n) => Some(format!("{n} matches")),
            FilterStatus::Error(e) => Some(e.clone()),
        }
    }

    /// The message shown instead of lines: `Formatting…`,
    /// `Binary body · 2.0 KB` or `No body`.
    pub fn message(&self) -> Option<String> {
        match &self.state {
            BodyState::None => None,
            BodyState::Formatting => Some("Formatting…".to_string()),
            BodyState::Ready(_) if self.image.is_some() => None,
            BodyState::Ready(doc) => match doc.kind() {
                BodyKind::Binary => {
                    let size = self.raw.as_ref().map_or(0, Bytes::len);
                    Some(format!("Binary body · {}", format_size(size)))
                }
                BodyKind::Empty => Some("No body".to_string()),
                BodyKind::Json | BodyKind::Text => None,
            },
        }
    }

    pub fn line_count(&self) -> Option<usize> {
        self.lines().map(|d| d.line_count())
    }

    /// The formatted text, as Copy puts it on the clipboard.
    pub fn text(&self) -> Option<String> {
        self.lines().map(|d| d.text().to_string())
    }

    /// How many rows the list built in its last frame.
    pub fn rows_built(&self) -> usize {
        self.rows_built
    }

    /// The current match lies past the clipped part of its line, so it
    /// can't be seen.
    pub fn current_match_hidden(&self) -> bool {
        let (Some(doc), Some(ix)) = (self.lines(), self.current) else {
            return false;
        };
        self.matches.get(ix).is_some_and(|(line, range)| {
            *line < doc.line_count() && range.end > doc.line_prefix(*line, MAX_LINE_BYTES).len()
        })
    }

    /// `3 / 17` while searching, `0 / 0` without matches.
    pub fn match_label(&self) -> Option<String> {
        if self.query.is_empty() {
            return None;
        }
        Some(match self.current {
            Some(ix) => format!("{} / {}", ix + 1, self.matches.len()),
            None => "0 / 0".to_string(),
        })
    }

    /// The selected byte range of the shown doc's text, if the window
    /// selection is in the body and not empty.
    pub fn selected_range(&self, cx: &App) -> Option<Range<usize>> {
        // Select All holds the body's own selection until the window's
        // next one replaces it.
        if self.selection.has_local_selection(cx) {
            let len = self.lines()?.text().len();
            return (len > 0).then_some(0..len);
        }
        let snapshot = self.selection.snapshot(cx)?;
        let me = Some(self.selection.entity_id());
        if snapshot.anchor().entity_id() != me || snapshot.cursor().entity_id() != me {
            return None;
        }
        let a = snapshot.anchor().content_key()?.value() as usize;
        let b = snapshot.cursor().content_key()?.value() as usize;
        let range = snap_to_chars(self.lines()?.text(), a.min(b)..a.max(b));
        (!range.is_empty()).then_some(range)
    }

    /// The selected text, as ⌘C copies it.
    pub fn selected_text(&self, cx: &App) -> Option<String> {
        let range = self.selected_range(cx)?;
        self.lines()?.text().get(range).map(str::to_string)
    }

    /// Drop a selection made in the body: its keys point into a doc that is
    /// no longer shown.
    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        let me = Some(self.selection.entity_id());
        let ours = self
            .selection
            .snapshot(cx)
            .is_some_and(|s| s.anchor().entity_id() == me || s.cursor().entity_id() == me);
        if ours {
            TextSelection::clear_for_window(self.window_id, cx);
        }
        self.selection.set_local_selection(false, cx);
    }

    fn select_all(&mut self, _: &SelectAllBody, window: &mut Window, cx: &mut Context<Self>) {
        if self.lines().is_none() {
            return;
        }
        TextSelection::clear(window, cx);
        self.selection.set_local_selection(true, cx);
        cx.notify();
    }

    fn copy_selection(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected_text(cx) {
            Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => cx.propagate(),
        }
    }

    fn find(&mut self, _: &FindInBody, window: &mut Window, cx: &mut Context<Self>) {
        self.search.focus_handle(cx).focus(window, cx);
    }

    /// Search the whole text off the UI thread; the newest query wins.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        self.search_generation += 1;
        self.query = self.search.read(cx).value().to_string();
        let doc = self.lines().cloned();
        let (Some(doc), false) = (doc, self.query.is_empty()) else {
            self.search_task = None;
            self.matches.clear();
            self.current = None;
            cx.notify();
            return;
        };
        let generation = self.search_generation;
        let query = self.query.clone();
        let search = cx.background_spawn(async move { doc.search(&query, false) });
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let matches = search.await;
            this.update(cx, |this, cx| {
                if this.search_generation != generation {
                    return;
                }
                this.matches = matches;
                this.current = (!this.matches.is_empty()).then_some(0);
                this.scroll_to_current();
                cx.notify();
            })
            .ok();
        }));
    }

    /// Move to the next (`1`) or previous (`-1`) match, wrapping around.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(current) = self.current else {
            return;
        };
        let len = self.matches.len() as isize;
        self.current = Some((current as isize + delta).rem_euclid(len) as usize);
        self.scroll_to_current();
        cx.notify();
    }

    fn scroll_to_current(&self) {
        if let Some((line, _)) = self.current.and_then(|ix| self.matches.get(ix)) {
            self.scroll.scroll_to_item(*line, ScrollStrategy::Center);
        }
    }

    /// Run the filter off the UI thread; the newest text wins. The body is
    /// parsed on the first run and kept for the next ones. An empty field,
    /// a bad path or a body that isn't JSON shows the whole body.
    fn run_filter(&mut self, cx: &mut Context<Self>) {
        self.filter_generation += 1;
        self.filter_query = self.filter.read(cx).value().to_string();
        let raw = self.raw.clone().filter(|_| self.filterable());
        let (Some(raw), Some(_)) = (raw, json_filter::normalize(&self.filter_query)) else {
            self.filter_task = None;
            self.set_filtered(None, None, cx);
            return;
        };
        let generation = self.filter_generation;
        let query = self.filter_query.clone();
        let cached = self.json.clone();
        let work = cx.background_spawn(async move {
            let json = match cached {
                Some(v) => Some(v),
                None => serde_json::from_slice::<Value>(&raw).ok().map(Arc::new),
            };
            let result = match &json {
                None => Err("Body is not valid JSON".to_string()),
                Some(v) => json_filter::filter(v, &query).map(|f| {
                    let doc = BodyDoc::build(f.text.as_bytes(), Some("application/json"));
                    (Arc::new(doc), f.count)
                }),
            };
            (json, result)
        });
        self.filter_task = Some(cx.spawn(async move |this, cx| {
            let (json, result) = work.await;
            this.update(cx, |this, cx| {
                if this.filter_generation != generation {
                    return;
                }
                this.json = json;
                match result {
                    Ok((doc, count)) => {
                        this.set_filtered(Some(doc), Some(FilterStatus::Matches(count)), cx)
                    }
                    Err(e) => this.set_filtered(None, Some(FilterStatus::Error(e)), cx),
                }
            })
            .ok();
        }));
    }

    /// Show `filtered` (or the body) from the top, searched again.
    fn set_filtered(
        &mut self,
        filtered: Option<Arc<BodyDoc>>,
        status: Option<FilterStatus>,
        cx: &mut Context<Self>,
    ) {
        let changed = match (&filtered, &self.filtered) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        self.filtered = filtered;
        self.filter_status = status;
        if changed {
            self.clear_selection(cx);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.run_search(cx);
        }
        cx.notify();
    }

    /// Hand an HTML page or PDF to the system viewer through a temp file.
    fn open_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(bytes), Some(preview)) = (self.raw.clone(), self.preview) else {
            return;
        };
        if matches!(preview, Preview::Image(_)) {
            return;
        }
        cx.spawn_in(window, async move |_, cx| {
            let written = cx
                .background_spawn(
                    async move { write_preview_file(&preview_dir(), &bytes, preview) },
                )
                .await;
            match written {
                Ok(url) => {
                    cx.update(|_, cx| cx.open_url(&url)).ok();
                }
                Err(e) => {
                    let note = error_note(format!("Couldn't open the response: {e}"));
                    cx.update(|window, cx| window.push_notification(note, cx))
                        .ok();
                }
            }
        })
        .detach();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = self.lines() {
            cx.write_to_clipboard(ClipboardItem::new_string(doc.text().to_string()));
        }
    }

    /// Ask where to save, then write the raw bytes off the UI thread. The
    /// save dialog confirms replacing an existing file.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = self.raw.clone() else {
            return;
        };
        let name = match (self.preview, self.doc().map(|d| d.kind())) {
            (Some(Preview::Image(kind)), _) => image_file_name(kind),
            (Some(Preview::Html), _) => "response.html",
            (Some(Preview::Pdf), _) => "response.pdf",
            (_, Some(BodyKind::Json)) => "response.json",
            (_, Some(BodyKind::Text)) => "response.txt",
            _ => "response.bin",
        };
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let chosen = cx.prompt_for_new_path(&dir, Some(name));
        cx.spawn_in(window, async move |_, cx| {
            let path = match chosen.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(e)) => return notify_save_error(e.to_string(), cx),
                _ => return,
            };
            let written = cx
                .background_spawn(async move { std::fs::write(&path, &bytes) })
                .await;
            if let Err(e) = written {
                notify_save_error(e.to_string(), cx);
            }
        })
        .detach();
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(doc) = self.lines().cloned() else {
            self.rows_built = 0;
            return Vec::new();
        };
        let count = doc.line_count();
        let range = range.start.min(count)..range.end.min(count);
        self.rows_built = range.len();
        let theme = cx.theme();
        let syntax = theme.highlight_theme.clone();
        let (match_bg, current_bg) = (theme.selection, theme.warning.opacity(0.5));
        let select_bg = theme.selection;
        let selected = self.selected_range(cx);
        let muted = theme.muted_foreground;
        let gutter_width = gutter_width(count, &theme.mono_font_family, window);
        range
            .map(|ix| {
                let line = doc.line_prefix(ix, MAX_LINE_BYTES);
                let clipped = line.len() < doc.line(ix).len();
                let lo = self.matches.partition_point(|(l, _)| *l < ix);
                let hi = self.matches.partition_point(|(l, _)| *l <= ix);
                let marks: Vec<_> = (lo..hi)
                    .map(|k| {
                        let bg = if self.current == Some(k) {
                            current_bg
                        } else {
                            match_bg
                        };
                        (self.matches[k].1.clone(), bg)
                    })
                    .collect();
                let highlights = row_highlights(
                    line.len(),
                    &doc.spans_prefix(ix, MAX_LINE_BYTES),
                    &marks,
                    |tok| tok_style(tok, &syntax),
                );
                let start = doc.line_start(ix);
                let in_row = selected.as_ref().and_then(|s| {
                    let (a, b) = (s.start.max(start), s.end.min(start + line.len()));
                    (a < b).then(|| a - start..b - start)
                });
                let highlights = with_selection(highlights, in_row, select_bg);
                let mut text = line.to_string();
                if clipped {
                    text.push('…');
                }
                let text = SharedString::from(text);
                h_flex()
                    .id(("body-row", ix))
                    .aria_label(text.clone())
                    .test_support()
                    .pl_2()
                    .pr_2()
                    .whitespace_nowrap()
                    // Line number; it takes no part in selection or copy.
                    .child(
                        div()
                            .id(("body-gutter", ix))
                            .aria_label(SharedString::from((ix + 1).to_string()))
                            .test_support()
                            .flex_none()
                            .w(gutter_width)
                            .mr_3()
                            .text_right()
                            .text_color(muted)
                            .child((ix + 1).to_string()),
                    )
                    .child(
                        div()
                            .id(("body-text", ix))
                            .test_support()
                            .child(BodyText::new(
                                ix,
                                text,
                                line.len(),
                                highlights,
                                self.geometry.clone(),
                            )),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lines = self.lines().is_some();
        let filterable = self.filterable() && self.image.is_none();
        let failed = matches!(self.filter_status, Some(FilterStatus::Error(_)));
        let filter_color = if failed {
            cx.theme().danger
        } else {
            cx.theme().muted_foreground
        };
        let open = match self.preview {
            Some(Preview::Html) => Some("Open in Browser"),
            Some(Preview::Pdf) => Some("Open in Viewer"),
            _ => None,
        };
        h_flex()
            .id("body-toolbar")
            .gap_2()
            .px_2()
            .py_1()
            .when(lines, |el| {
                el.child(
                    div()
                        .id("body-search")
                        .w_64()
                        .min_w_24()
                        .child(Input::new(&self.search).small()),
                )
                .when_some(self.match_label(), |el, count| {
                    el.child(
                        div()
                            .id("match-count")
                            .aria_label(count.clone())
                            .test_support()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(count),
                    )
                })
                .when(self.current_match_hidden(), |el| {
                    el.child(
                        div()
                            .id("match-hidden")
                            .test_support()
                            .text_sm()
                            .text_color(cx.theme().warning)
                            .child("Match beyond the displayed part of the line"),
                    )
                })
            })
            .when(filterable, |el| {
                el.child(
                    div()
                        .id("body-filter")
                        .test_support()
                        .w_64()
                        .min_w_24()
                        .child(Input::new(&self.filter).small()),
                )
                .when_some(self.filter_label(), |el, text| {
                    el.child(
                        div()
                            .id("filter-status")
                            .aria_label(text.clone())
                            .test_support()
                            // A count never shrinks; a long error is cut.
                            .map(|el| {
                                if failed {
                                    el.min_w_0().max_w_48().truncate()
                                } else {
                                    el.flex_none().whitespace_nowrap()
                                }
                            })
                            .text_sm()
                            .text_color(filter_color)
                            .child(text),
                    )
                })
            })
            .when_some(self.image_caption(), |el, caption| {
                el.child(
                    div()
                        .id("body-image-caption")
                        .aria_label(caption.clone())
                        .test_support()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(caption),
                )
            })
            .child(div().flex_1())
            .when(lines, |el| {
                el.child(
                    div().id("body-copy").test_support().child(
                        Button::new("body-copy-button")
                            .label("Copy")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    ),
                )
            })
            .when_some(open, |el, label| {
                el.child(
                    div().id("body-open").test_support().child(
                        Button::new("body-open-button")
                            .label(label)
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_external(window, cx)),
                            ),
                    ),
                )
            })
            .child(
                div().id("body-save").test_support().child(
                    Button::new("body-save-button")
                        .label("Save…")
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                ),
            )
    }
}

fn image_format(kind: ImageType) -> ImageFormat {
    match kind {
        ImageType::Png => ImageFormat::Png,
        ImageType::Jpeg => ImageFormat::Jpeg,
        ImageType::Gif => ImageFormat::Gif,
        ImageType::Webp => ImageFormat::Webp,
        ImageType::Svg => ImageFormat::Svg,
        ImageType::Bmp => ImageFormat::Bmp,
        ImageType::Ico => ImageFormat::Ico,
        ImageType::Tiff => ImageFormat::Tiff,
    }
}

fn image_file_name(kind: ImageType) -> &'static str {
    match kind {
        ImageType::Png => "response.png",
        ImageType::Jpeg => "response.jpg",
        ImageType::Gif => "response.gif",
        ImageType::Webp => "response.webp",
        ImageType::Svg => "response.svg",
        ImageType::Bmp => "response.bmp",
        ImageType::Ico => "response.ico",
        ImageType::Tiff => "response.tiff",
    }
}

fn notify_save_error(error: String, cx: &mut gpui_kit::AsyncWindowContext) {
    let note = error_note(format!("Couldn't save the response: {error}"));
    cx.update(|window, cx| window.push_notification(note, cx))
        .ok();
}

/// The theme colour of a JSON token.
pub fn tok_style(tok: Tok, theme: &HighlightTheme) -> Option<HighlightStyle> {
    let name = match tok {
        Tok::Key => "property",
        Tok::String => "string",
        Tok::Number => "number",
        Tok::Bool => "boolean",
        Tok::Null => "constant",
        Tok::Punct => "punctuation",
        Tok::Plain => return None,
    };
    theme.style(name)
}

/// Non-overlapping highlights for a row of `len` bytes: the token colours
/// from `spans`, with a background on the `marks` (search matches) drawn over
/// them. Ranges past `len` are clipped.
pub fn row_highlights(
    len: usize,
    spans: &[(Range<usize>, Tok)],
    marks: &[(Range<usize>, Hsla)],
    style: impl Fn(Tok) -> Option<HighlightStyle>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut cuts: Vec<usize> = spans
        .iter()
        .map(|(r, _)| r)
        .chain(marks.iter().map(|(r, _)| r))
        .flat_map(|r| [r.start.min(len), r.end.min(len)])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| {
            let (start, end) = (w[0], w[1]);
            let covers = |r: &Range<usize>| r.start <= start && end <= r.end;
            let color = spans
                .iter()
                .find(|(r, _)| covers(r))
                .and_then(|(_, tok)| style(*tok));
            let background = marks.iter().find(|(r, _)| covers(r)).map(|(_, bg)| *bg);
            if color.is_none() && background.is_none() {
                return None;
            }
            let mut highlight = color.unwrap_or_default();
            if background.is_some() {
                highlight.background_color = background;
            }
            Some((start..end, highlight))
        })
        .collect()
}

impl Focusable for BodyView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BodyView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = self.doc().is_some_and(|d| d.kind() != BodyKind::Empty);
        let theme = cx.theme();
        let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
        let content = if let Some(message) = self.message() {
            let busy = matches!(self.state, BodyState::Formatting);
            h_flex()
                .gap_2()
                .p_2()
                .when(busy, |el| {
                    el.child(
                        div()
                            .id("body-spinner")
                            .test_support()
                            .child(Spinner::new().small()),
                    )
                })
                .child(
                    div()
                        .id("body-message")
                        .aria_label(message.clone())
                        .test_support()
                        .text_color(muted)
                        .child(message),
                )
                .into_any_element()
        } else if let Some(image) = self.image.clone() {
            div()
                .id("body-image")
                .test_support()
                .size_full()
                .p_2()
                .child(
                    img(image)
                        .size_full()
                        .object_fit(ObjectFit::ScaleDown)
                        .with_fallback(move || {
                            div()
                                .id("body-image-error")
                                .test_support()
                                .text_color(muted)
                                .child("Couldn't decode the image")
                                .into_any_element()
                        }),
                )
                .into_any_element()
        } else if let Some(doc) = self.lines().cloned() {
            let list = uniform_list(
                "body-rows",
                doc.line_count(),
                cx.processor(|this, range: Range<usize>, window, cx| {
                    this.render_rows(range, window, cx)
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .font_family(mono)
            .text_sm()
            .into_any_element();
            BodySelectionLayer::new(
                list,
                self.scroll.clone(),
                self.selection.clone(),
                self.geometry.clone(),
                doc,
            )
            .into_any_element()
        } else {
            div().into_any_element()
        };
        v_flex()
            .id("body-view")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(Self::find))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy_selection))
            .when(toolbar, |el| el.child(self.render_toolbar(cx)))
            .child(div().flex_1().min_h_0().child(content))
    }
}
