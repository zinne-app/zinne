//! The response body: formatted off the UI thread, rendered as a virtual list
//! of highlighted lines, with search, copy and save.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use crate::ui::dialog::error_note;
use bytes::Bytes;
use gpui_kit::component::button::Button;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    HighlightStyle, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, StyledText,
    Subscription, Task, TestSupportExt as _, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, uniform_list,
};
use zinne_workspace::body::{BodyDoc, BodyKind, Tok, format_size};

use crate::actions::FindInBody;

/// A line longer than this renders clipped, so a huge line can't stall a
/// frame. The full text is still searched, copied and saved.
pub const MAX_LINE_BYTES: usize = 2000;

const CONTEXT: &str = "ResponseBody";

enum BodyState {
    /// No response, or one without a body to show.
    None,
    Formatting,
    Ready(Arc<BodyDoc>),
}

pub struct BodyView {
    focus: FocusHandle,
    /// The bytes as received, for Save.
    raw: Option<Bytes>,
    state: BodyState,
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
    _subscriptions: Vec<Subscription>,
}

impl BodyView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subscriptions =
            vec![
                cx.subscribe_in(&search, window, |this, _, event, _, cx| match event {
                    InputEvent::Change => {
                        // Enter can report a change too; only a new query searches.
                        if this.search.read(cx).value() != this.query {
                            this.run_search(cx)
                        }
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.step(if *shift { -1 } else { 1 }, cx)
                    }
                    _ => {}
                }),
            ];
        BodyView {
            focus: cx.focus_handle(),
            raw: None,
            state: BodyState::None,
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
            _subscriptions: subscriptions,
        }
    }

    /// Show a new body. It is formatted off the UI thread, with
    /// "Formatting…" shown meanwhile; a newer body supersedes it.
    pub fn set_body(&mut self, body: Bytes, content_type: Option<String>, cx: &mut Context<Self>) {
        self.reset(cx);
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
        self.build_generation += 1;
        self.build = None;
        self.raw = None;
        self.state = BodyState::None;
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

    /// A doc with lines to list (JSON or text).
    fn lines(&self) -> Option<&Arc<BodyDoc>> {
        self.doc()
            .filter(|d| matches!(d.kind(), BodyKind::Json | BodyKind::Text))
    }

    /// The message shown instead of lines: `Formatting…`,
    /// `Binary body · 2.0 KB` or `No body`.
    pub fn message(&self) -> Option<String> {
        match &self.state {
            BodyState::None => None,
            BodyState::Formatting => Some("Formatting…".to_string()),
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
        let name = match self.doc().map(|d| d.kind()) {
            Some(BodyKind::Json) => "response.json",
            Some(BodyKind::Text) => "response.txt",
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

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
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
                let mut text = line.to_string();
                if clipped {
                    text.push('…');
                }
                let text = SharedString::from(text);
                div()
                    .id(("body-row", ix))
                    .aria_label(text.clone())
                    .test_support()
                    .px_2()
                    .whitespace_nowrap()
                    .child(StyledText::new(text).with_highlights(highlights))
                    .into_any_element()
            })
            .collect()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lines = self.lines().is_some();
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
                .child(div().flex_1())
                .child(
                    div().id("body-copy").test_support().child(
                        Button::new("body-copy-button")
                            .label("Copy")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    ),
                )
            })
            .when(!lines, |el| el.child(div().flex_1()))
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
        } else if let Some(doc) = self.lines() {
            uniform_list(
                "body-rows",
                doc.line_count(),
                cx.processor(|this, range: Range<usize>, _, cx| this.render_rows(range, cx)),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .font_family(mono)
            .text_sm()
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
            .when(toolbar, |el| el.child(self.render_toolbar(cx)))
            .child(div().flex_1().min_h_0().child(content))
    }
}
