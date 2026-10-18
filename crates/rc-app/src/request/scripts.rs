//! The Script sub-tab: pre-request and post-response scripts. They are kept
//! in the request file but not run yet.

use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, px,
};
use rc_core::model::Scripts;

const NOTE: &str = "Scripts run in a later version";

pub struct ScriptsEditor {
    pre: Entity<EditorState>,
    post: Entity<EditorState>,
    /// What the editors hold: the last scripts emitted or set.
    scripts: Scripts,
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
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id("scripts")
            .gap_2()
            .child(
                div()
                    .id("script-note")
                    .aria_label(NOTE)
                    .test_support()
                    .text_sm()
                    .text_color(muted)
                    .child(NOTE),
            )
            .child(div().text_sm().child("Pre-request"))
            .child(div().h(px(200.)).child(Editor::new(&self.pre).h_full()))
            .child(div().text_sm().child("Post-response"))
            .child(div().h(px(200.)).child(Editor::new(&self.post).h_full()))
    }
}
