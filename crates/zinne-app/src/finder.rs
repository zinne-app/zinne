//! ⌘P: a modal listing every open collection's requests, ranked by our fuzzy
//! matcher. Enter opens the highlighted request.

use std::ops::Range;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, h_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, FontWeight, HighlightStyle,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, TestSupportExt as _,
    Window, div, px,
};
use zinne_workspace::finder::{FinderHit, find_requests};

use crate::model::WorkspaceModel;
use crate::palette::{close_command_dialog, open_command_dialog, select_top};

/// At most this many hits are listed; typing narrows the rest.
pub const FINDER_LIMIT: usize = 50;

pub struct Finder {
    model: Entity<WorkspaceModel>,
    state: Entity<CommandState>,
    hits: Vec<FinderHit>,
    /// Requests left out of an empty-query listing.
    more: usize,
    /// The collections revision the hits were found in.
    revision: u64,
    /// Highlight the top row on the next render (the hits changed).
    select_top: bool,
    restore: FocusHandle,
    _observe: Subscription,
}

impl Finder {
    /// Opens the finder as a modal dialog. Closing it puts focus back where
    /// it was, or on `restore` when nothing was focused.
    pub fn open(
        model: Entity<WorkspaceModel>,
        restore: FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let state = cx.new(|cx| {
            let mut state = CommandState::new(window, cx);
            // Start with no highlight, so gpui-kit doesn't scroll to its own
            // pick before `select_top` runs.
            state.set_selected_index(None, window, cx);
            state
        });
        let finder = cx.new(|cx| {
            let mut finder = Finder {
                // Follow reloads and file operations while open.
                _observe: cx.observe(&model, |this: &mut Self, _, cx| {
                    if this.model.read(cx).ws.collections_revision() != this.revision {
                        let query = this.state.read(cx).query(cx);
                        this.set_query(&query, cx);
                    }
                }),
                model,
                state: state.clone(),
                hits: Vec::new(),
                more: 0,
                revision: 0,
                select_top: true,
                restore: restore.clone(),
            };
            finder.set_query("", cx);
            finder
        });
        open_command_dialog("finder", finder.clone(), state, restore, window, cx);
        finder
    }

    /// The listed hits, best first.
    pub fn hits(&self) -> &[FinderHit] {
        &self.hits
    }

    /// How many requests an empty query leaves out ("N more — type to narrow").
    pub fn more(&self) -> usize {
        self.more
    }

    /// The highlighted row, if any.
    pub fn selected(&self, cx: &App) -> Option<usize> {
        self.state.read(cx).selected_index().map(|ix| ix.row)
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        self.revision = ws.collections_revision();
        if query.is_empty() {
            self.hits = find_requests(ws, "", usize::MAX);
            self.more = self.hits.len().saturating_sub(FINDER_LIMIT);
            self.hits.truncate(FINDER_LIMIT);
        } else {
            self.hits = find_requests(ws, query, FINDER_LIMIT);
            self.more = 0;
        }
        self.select_top = true;
        cx.notify();
    }

    fn confirm(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.hits.get(row) else {
            return;
        };
        let (c, path) = (hit.collection, hit.path.clone());
        close_command_dialog(&self.restore, window, cx);
        self.model.update(cx, |m, cx| {
            m.ws.open_request(c, &path);
            cx.notify();
        });
    }
}

/// Byte ranges of the chars at `indices` in `text`, adjacent ones merged.
/// Indices past the end are ignored.
pub fn bold_ranges(text: &str, indices: &[usize]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (ix, (start, ch)) in text.char_indices().enumerate() {
        if !indices.contains(&ix) {
            continue;
        }
        let end = start + ch.len_utf8();
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
    ranges
}

/// `text` with the chars at `indices` in bold.
pub(crate) fn bold_text(text: String, indices: &[usize]) -> StyledText {
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    let ranges = bold_ranges(&text, indices);
    StyledText::new(text).with_highlights(ranges.into_iter().map(|r| (r, bold)))
}

fn hit_row(ix: usize, hit: &FinderHit, cx: &App) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .id(("finder-hit", ix))
        .aria_label(format!("{}  {}", hit.method, hit.label))
        .test_support()
        .flex_1()
        .gap_2()
        .child(
            div()
                .w(px(56.))
                .flex_none()
                .text_xs()
                .text_color(muted)
                .child(hit.method.clone()),
        )
        .child(bold_text(hit.label.clone(), &hit.indices))
}

impl Render for Finder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        if std::mem::take(&mut self.select_top) {
            select_top(&self.state, !self.hits.is_empty(), window, cx);
        }
        let mut items: Vec<CommandItem> = self
            .hits
            .iter()
            .enumerate()
            .map(|(ix, hit)| {
                let hit = hit.clone();
                CommandItem::new()
                    .label(hit.label.clone())
                    .child(move |_, cx| hit_row(ix, &hit, cx))
            })
            .collect();
        if self.more > 0 {
            let text = format!("{} more — type to narrow", self.more);
            items.push(CommandItem::new().disabled(true).child(move |_, cx| {
                div()
                    .id("finder-more")
                    .aria_label(text.clone())
                    .test_support()
                    .text_color(cx.theme().muted_foreground)
                    .child(text.clone())
            }));
        }
        let on_query = this.clone();
        Command::new(&self.state)
            .bordered(false)
            .filterable(false)
            .placeholder("Find a request…")
            .items(items)
            .on_query(move |query, _, cx| {
                on_query
                    .update(cx, |finder, cx| finder.set_query(query, cx))
                    .ok();
            })
            .on_confirm(move |ix, window, cx| {
                this.update(cx, |finder, cx| finder.confirm(ix.row, window, cx))
                    .ok();
            })
    }
}
