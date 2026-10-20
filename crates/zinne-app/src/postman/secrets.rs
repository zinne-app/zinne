//! The Secrets section of the Postman import dialogs: one row per R19
//! candidate with a `Keep secret` toggle, on by default, shown before
//! anything is written. Reused by the environment import (Task 18).

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding,
    NoAction, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, Window, div, prelude::FluentBuilder as _,
};
use zinne_postman::{SecretCandidate, SecretReason, SecretScope};

const SECRETS_CONTEXT: &str = "PostmanSecrets";

/// In the Secrets section Enter is unbound, so it presses the focused
/// toggle instead of the dialog's confirm (the `SyncDetail` precedent).
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("enter", NoAction, Some(SECRETS_CONTEXT))]
}

/// `<env or collection> · <name> · marked secret | name looks secret`.
pub fn secret_row_text(c: &SecretCandidate) -> String {
    let scope = match &c.scope {
        SecretScope::Environment(env) => env.as_str(),
        SecretScope::Collection => "Collection",
    };
    let reason = match c.reason {
        SecretReason::MarkedSecret => "marked secret",
        SecretReason::LooksSecret => "name looks secret",
    };
    format!("{scope} · {} · {reason}", c.name)
}

/// The user flipped candidate `ix`'s toggle; `secret` is its new state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecretToggled {
    pub ix: usize,
    pub secret: bool,
}

/// The candidates and their toggles. The owner applies each
/// [`SecretToggled`] to its import and hands back fresh candidates after
/// preparing again.
pub struct SecretsSection {
    candidates: Vec<SecretCandidate>,
    /// The section itself: holds the focus when the focused toggle goes.
    focus_handle: FocusHandle,
    /// One per toggle, so each is a tab stop the keyboard can reach.
    focus: Vec<FocusHandle>,
    /// Toggles dropped by a shorter list; render moves the focus off them.
    dropped: Vec<FocusHandle>,
    /// While an import is being written the choices are fixed.
    disabled: bool,
}

impl EventEmitter<SecretToggled> for SecretsSection {}

impl SecretsSection {
    pub fn new(candidates: Vec<SecretCandidate>, cx: &mut Context<Self>) -> Self {
        let mut section = SecretsSection {
            candidates: Vec::new(),
            focus_handle: cx.focus_handle(),
            focus: Vec::new(),
            dropped: Vec::new(),
            disabled: false,
        };
        section.set_candidates(candidates, cx);
        section
    }

    pub fn candidates(&self) -> &[SecretCandidate] {
        &self.candidates
    }

    /// Show `candidates` instead, e.g. after preparing again.
    pub fn set_candidates(&mut self, candidates: Vec<SecretCandidate>, cx: &mut Context<Self>) {
        while self.focus.len() < candidates.len() {
            self.focus.push(cx.focus_handle().tab_stop(true));
        }
        if self.focus.len() > candidates.len() {
            let gone = self.focus.split_off(candidates.len());
            self.dropped.extend(gone);
        }
        self.candidates = candidates;
        cx.notify();
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        cx.notify();
    }

    /// Move the keyboard focus to toggle `ix`.
    pub fn focus_toggle(&self, ix: usize, window: &mut Window, cx: &mut App) {
        if let Some(handle) = self.focus.get(ix) {
            handle.focus(window, cx);
        }
    }

    /// The toggle that has the keyboard focus, if any.
    pub fn focused_toggle(&self, window: &Window) -> Option<usize> {
        self.focus.iter().position(|f| f.is_focused(window))
    }

    /// Whether the focus is on the section or one of its toggles.
    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let Some(c) = self.candidates.get_mut(ix) else {
            return;
        };
        c.secret = !c.secret;
        let secret = c.secret;
        cx.emit(SecretToggled { ix, secret });
        cx.notify();
    }
}

impl Render for SecretsSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A toggle that went had the focus: the last remaining toggle takes
        // it, or the section itself, so it stays inside the dialog.
        if std::mem::take(&mut self.dropped)
            .iter()
            .any(|f| f.is_focused(window))
        {
            let next = self.focus.last().unwrap_or(&self.focus_handle).clone();
            window.defer(cx, move |window, cx| next.focus(window, cx));
        }
        if self.candidates.is_empty() {
            return div().track_focus(&self.focus_handle).into_any_element();
        }
        let theme = cx.theme();
        let (muted, ring) = (theme.muted_foreground, theme.ring);
        let rows = self.candidates.iter().enumerate().map(|(ix, c)| {
            let focus = self.focus[ix].clone();
            let focused = focus.is_focused(window);
            let text = SharedString::from(secret_row_text(c));
            let toggle = div()
                .id(SharedString::from(format!("secret-toggle-{ix}")))
                .aria_label("Keep secret")
                .test_support()
                .track_focus(&focus)
                .flex_none()
                .px_1()
                .rounded_sm()
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .when(focused, |el| el.border_color(ring))
                .on_click(cx.listener(move |s, _, window, cx| {
                    s.focus_toggle(ix, window, cx);
                    s.toggle(ix, cx);
                }))
                .child(
                    Switch::new(SharedString::from(format!("secret-switch-{ix}")))
                        .small()
                        .checked(c.secret)
                        .disabled(self.disabled)
                        .tab_stop(false)
                        .label("Keep secret"),
                );
            h_flex()
                .gap_2()
                .child(
                    div()
                        .id(SharedString::from(format!("secret-row-{ix}")))
                        .aria_label(text.clone())
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(text),
                )
                .child(toggle)
        });
        v_flex()
            .id("postman-secrets")
            .key_context(SECRETS_CONTEXT)
            .track_focus(&self.focus_handle)
            .gap_1()
            .child("Secrets")
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("Kept secrets go to .local/secrets, never into a committed file."),
            )
            .children(rows)
            .into_any_element()
    }
}
