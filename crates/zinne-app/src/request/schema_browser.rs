//! The schema browser: a dialog that reads through a GraphQL schema page by
//! page, with a search over all of it.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::input::{Enter, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use zinne_graphql::{Content, Entry, Line, Page, browse, search};
use zinne_workspace::graphql::CachedSchema;

use crate::ui::buttons::icon_button;
use crate::ui::dialog::{DialogSize, done_footer};
use crate::ui::empty::empty_state;
use crate::ui::list_row::{ROW_HEIGHT, list_row};

pub struct SchemaBrowser {
    schema: Arc<CachedSchema>,
    search: Entity<InputState>,
    /// The pages gone through, the shown one last.
    pages: Vec<Page>,
    content: Content,
    /// What the search found, shown in place of the page's own lines.
    found: Option<Vec<Line>>,
    /// The highlighted line, which Enter opens.
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
    _subscription: Subscription,
}

impl SchemaBrowser {
    pub fn open(schema: Arc<CachedSchema>, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let view = cx.new(|cx| {
            let search =
                cx.new(|cx| InputState::new(window, cx).placeholder("Search types and fields"));
            let subscription = cx.subscribe(&search, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.on_search(cx);
                }
            });
            SchemaBrowser {
                content: browse(&schema.schema, &Page::Schema).expect("every schema has it"),
                schema,
                search,
                pages: vec![Page::Schema],
                found: None,
                selected: None,
                scroll: UniformListScrollHandle::new(),
                _subscription: subscription,
            }
        });
        let content = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("GraphQL Schema")
                .w(DialogSize::M.width())
                .child(content.clone())
                .footer(done_footer())
        });
        let search = view.read(cx).search.focus_handle(cx);
        window.defer(cx, move |window, cx| search.focus(window, cx));
        view
    }

    /// The lines shown: what the search found, or the page's.
    pub fn lines(&self) -> &[Line] {
        self.found.as_ref().unwrap_or(&self.content.lines)
    }

    fn on_search(&mut self, cx: &mut Context<Self>) {
        let text = self.search.read(cx).value();
        self.found = (!text.trim().is_empty()).then(|| {
            let entries = search(&self.schema.schema, &text).into_iter();
            entries.map(Line::Entry).collect()
        });
        // Enter opens the best match.
        self.selected = self.found.as_ref().filter(|f| !f.is_empty()).map(|_| 0);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn go(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.pages.last() != Some(&page) {
            self.pages.push(page);
        }
        self.show_last(window, cx);
    }

    /// Leave the search, or else the page.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.found.is_none() && self.pages.len() > 1 {
            self.pages.pop();
        }
        self.show_last(window, cx);
    }

    fn show_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.pages.last().expect("the first page stays");
        // A schema may name a type it doesn't hold.
        match browse(&self.schema.schema, page) {
            Some(content) => self.content = content,
            None => {
                self.pages.pop();
            }
        }
        self.found = None;
        self.selected = None;
        // Emits no change.
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// Highlight the next line that isn't a heading, down or up.
    fn move_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        let is_entry = |ix: &usize| matches!(self.lines()[*ix], Line::Entry(_));
        let len = self.lines().len();
        let next = match (self.selected, down) {
            (Some(at), true) => (at + 1..len).find(is_entry),
            (Some(at), false) => (0..at).rev().find(is_entry),
            (None, true) => (0..len).find(is_entry),
            (None, false) => None,
        };
        if let Some(ix) = next {
            self.selected = Some(ix);
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn open_line(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Line::Entry(Entry {
            page: Some(page), ..
        })) = self.lines().get(ix)
        {
            self.go(page.clone(), window, cx);
        }
    }

    fn render_lines(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
        let lines = &self.lines()[range.clone()];
        let rows = range.zip(lines).map(|(ix, line)| {
            let entry = match line {
                Line::Heading(text) => {
                    return h_flex()
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .text_xs()
                        .text_color(muted)
                        .child(*text)
                        .into_any_element();
                }
                Line::Entry(entry) => entry,
            };
            let mut label = format!("{}: {}", entry.name, entry.detail);
            if entry.deprecated {
                label.push_str(" (deprecated)");
            }
            list_row(("schema-line", ix), self.selected == Some(ix), cx)
                .aria_label(label)
                .w_full()
                .child(
                    div()
                        .flex_none()
                        .max_w(px(320.))
                        .truncate()
                        .font_family(mono.clone())
                        .when(entry.deprecated, |el| el.line_through())
                        .child(entry.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w(px(240.))
                        .truncate()
                        .font_family(mono.clone())
                        .text_color(theme.primary)
                        .child(entry.detail.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(muted)
                        .child(entry.note.clone()),
                )
                .when(entry.page.is_some(), |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_line(ix, window, cx);
                        }))
                })
                .into_any_element()
        });
        rows.collect()
    }
}

impl Render for SchemaBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = SharedString::from(match self.found {
            Some(_) => "Search".to_string(),
            None => self.content.title.clone(),
        });
        let at_start = self.pages.len() == 1 && self.found.is_none();
        let back = icon_button("button", IconName::ArrowLeft, "Back")
            .disabled(at_start)
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)));
        let docs = self.found.is_none() && !self.content.docs.is_empty();
        let lines = if self.lines().is_empty() {
            let title = match self.found {
                Some(_) => "No matches",
                None => "Nothing more to show",
            };
            empty_state("schema-empty", IconName::Inbox, title, None, cx)
        } else {
            uniform_list(
                "schema-lines",
                self.lines().len(),
                cx.processor(|this, range: Range<usize>, _, cx| this.render_lines(range, cx)),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element()
        };
        v_flex()
            .id("schema-browser")
            .test_support()
            .h(px(480.))
            .gap_2()
            .text_sm()
            // The search keeps the focus: its own keys move the highlight.
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.move_selection(true, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.move_selection(false, cx);
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                if let Some(ix) = this.selected {
                    this.open_line(ix, window, cx);
                }
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("schema-back")
                            .test_support()
                            .flex_none()
                            .child(back),
                    )
                    .child(
                        div()
                            .id("schema-title")
                            .aria_label(title.clone())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .id("schema-search")
                            .test_support()
                            .w_64()
                            .child(Input::new(&self.search).small()),
                    ),
            )
            .when(docs, |el| {
                el.child(
                    div()
                        .id("schema-docs")
                        .test_support()
                        .flex_none()
                        .max_h(px(140.))
                        .overflow_y_scroll()
                        .px_2()
                        .child(TextView::markdown(
                            "schema-docs-text",
                            self.content.docs.clone(),
                        )),
                )
            })
            .child(div().flex_1().min_h_0().child(lines))
    }
}
