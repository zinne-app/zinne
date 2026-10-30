//! The Script sub-tab: the scripts the request inherits (read-only), then its
//! own pre-request and post-response editors.

use crate::ui::header::section_header;
use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window, div, px,
};
use zinne_core::inherit::InheritedScripts;
use zinne_core::model::Scripts;

/// Lines an inherited script shows before `Show all`.
const COLLAPSED_LINES: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Phase {
    Pre,
    Post,
}

pub struct ScriptsEditor {
    pre: Entity<EditorState>,
    post: Entity<EditorState>,
    /// What the editors hold: the last scripts emitted or set.
    scripts: Scripts,
    inherited: Vec<InheritedScripts>,
    /// The inherited blocks shown in full.
    expanded: HashSet<(Phase, usize)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Scripts> for ScriptsEditor {}

impl ScriptsEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("javascript")
                    .soft_wrap(true)
            })
        };
        let pre = editor(window, cx);
        let post = editor(window, cx);
        let subscriptions = [&pre, &post]
            .into_iter()
            .map(|e| {
                cx.subscribe(e, |this, _, event, cx| {
                    if let InputEvent::Change = event {
                        this.changed(cx);
                    }
                })
            })
            .collect();
        ScriptsEditor {
            pre,
            post,
            scripts: Scripts::default(),
            inherited: Vec::new(),
            expanded: HashSet::new(),
            _subscriptions: subscriptions,
        }
    }

    /// The scripts the editors hold.
    pub fn scripts(&self) -> &Scripts {
        &self.scripts
    }

    pub fn focus_pre(&self, window: &mut Window, cx: &mut App) {
        self.pre.focus_handle(cx).focus(window, cx);
    }

    pub fn focus_post(&self, window: &mut Window, cx: &mut App) {
        self.post.focus_handle(cx).focus(window, cx);
    }

    /// Show `scripts`. Emits nothing.
    pub fn set_scripts(&mut self, scripts: &Scripts, window: &mut Window, cx: &mut Context<Self>) {
        self.scripts = scripts.clone();
        self.pre
            .update(cx, |s, cx| s.set_value(scripts.pre.clone(), window, cx));
        self.post
            .update(cx, |s, cx| s.set_value(scripts.post.clone(), window, cx));
        cx.notify();
    }

    /// Show the scripts the request inherits, outermost first.
    pub fn set_inherited(&mut self, levels: Vec<InheritedScripts>, cx: &mut Context<Self>) {
        if self.inherited != levels {
            self.inherited = levels;
            self.expanded.clear();
            cx.notify();
        }
    }

    /// `<ix>` in the ids is the index among the levels that set a script for
    /// this phase.
    ///
    /// One block per level that sets a script for `phase`: its header, the
    /// script read-only (3 lines unless expanded) and a toggle for the rest.
    fn blocks(&self, phase: Phase, cx: &mut Context<Self>) -> Vec<gpui_kit::AnyElement> {
        let theme = cx.theme();
        let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
        let (id, name) = match phase {
            Phase::Pre => ("inherited-pre", "inherited-pre"),
            Phase::Post => ("inherited-post", "inherited-post"),
        };
        let mut out = Vec::new();
        for (ix, level) in self
            .inherited
            .iter()
            .filter(|l| !self.script(l, phase).trim().is_empty())
            .enumerate()
        {
            let script = self.script(level, phase).trim_end();
            let lines: Vec<&str> = script.lines().collect();
            let long = lines.len() > COLLAPSED_LINES;
            let full = self.expanded.contains(&(phase, ix));
            let shown = if long && !full {
                lines[..COLLAPSED_LINES].join("\n")
            } else {
                script.to_string()
            };
            let header = format!("Inherited from {}", level.level.label());
            let mut block = v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child(header.clone()))
                .child(
                    div()
                        .id((id, ix))
                        .aria_label(format!("{header}\n{shown}"))
                        .test_support()
                        .font_family(mono.clone())
                        .text_sm()
                        .child(shown),
                );
            if long {
                let toggle_id = SharedString::from(format!("{name}-{ix}-toggle"));
                let label = if full { "Show Less" } else { "Show All" };
                block = block.child(
                    div()
                        .id(toggle_id.clone())
                        .aria_label(label)
                        .test_support()
                        .child(
                            Button::new(SharedString::from(format!("{toggle_id}-button")))
                                .label(label)
                                .ghost()
                                .xsmall()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.expanded.remove(&(phase, ix)) {
                                        this.expanded.insert((phase, ix));
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            out.push(block.into_any_element());
        }
        out
    }

    fn script<'a>(&self, level: &'a InheritedScripts, phase: Phase) -> &'a str {
        match phase {
            Phase::Pre => &level.scripts.pre,
            Phase::Post => &level.scripts.post,
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        let scripts = Scripts {
            pre: self.pre.read(cx).value().to_string(),
            post: self.post.read(cx).value().to_string(),
        };
        if scripts != self.scripts {
            self.scripts = scripts.clone();
            cx.emit(scripts);
        }
    }
}

impl Render for ScriptsEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (pre, post) = (self.blocks(Phase::Pre, cx), self.blocks(Phase::Post, cx));
        v_flex()
            .id("scripts")
            .gap_2()
            .child(section_header(
                "scripts-pre-header",
                "Pre-request Script",
                None,
                cx,
            ))
            .children(pre)
            .child(div().h(px(200.)).child(Editor::new(&self.pre).h_full()))
            .child(section_header(
                "scripts-post-header",
                "Post-response Script",
                None,
                cx,
            ))
            .children(post)
            .child(div().h(px(200.)).child(Editor::new(&self.post).h_full()))
    }
}
