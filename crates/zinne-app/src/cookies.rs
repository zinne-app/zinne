//! The cookies dialog: what the current collection's engine holds in its
//! jar, with a button to clear it.

use crate::ui::dialog::{DialogSize, done_footer};
use crate::ui::empty::empty_state;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_http::CookieInfo;
use zinne_workspace::workspace::{CollectionId, Workspace};

use crate::env::current_collection;
use crate::model::WorkspaceModel;

/// Empty the jar of the current collection's engine.
pub fn clear_cookies(ws: &Workspace) {
    if let Some(open) = current_collection(ws).and_then(|c| ws.collection(c)) {
        open.engine.clear_cookies();
    }
}

pub struct CookiesView {
    model: Entity<WorkspaceModel>,
    c: CollectionId,
    cookies: Vec<CookieInfo>,
    _observe: Subscription,
}

impl CookiesView {
    /// Open the dialog for the current collection. `None` when no
    /// collection is open.
    pub fn open(
        model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let c = current_collection(&model.read(cx).ws)?;
        let view = cx.new(|cx| {
            let mut view = CookiesView {
                // A run that sets cookies while the dialog is open shows up.
                _observe: cx.observe(&model, |this: &mut CookiesView, _, cx| this.refresh(cx)),
                model,
                c,
                cookies: Vec::new(),
            };
            view.refresh(cx);
            view
        });
        let content = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Cookies")
                .w(DialogSize::M.width())
                .child(content.clone())
                .footer(done_footer())
        });
        Some(view)
    }

    /// The cookies listed.
    pub fn cookies(&self) -> &[CookieInfo] {
        &self.cookies
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let cookies = self
            .model
            .read(cx)
            .ws
            .collection(self.c)
            .map(|o| o.engine.cookies())
            .unwrap_or_default();
        if cookies != self.cookies {
            self.cookies = cookies;
            cx.notify();
        }
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.model.read(cx).ws.collection(self.c) {
            open.engine.clear_cookies();
        }
        self.refresh(cx);
    }
}

impl Render for CookiesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let cell = |text: String, width: f32| div().w(px(width)).flex_none().truncate().child(text);
        let row = |name: &str, value: &str, domain: &str, path: &str| {
            h_flex()
                .gap_2()
                .child(cell(name.to_string(), 140.))
                .child(div().flex_1().min_w_0().truncate().child(value.to_string()))
                .child(cell(domain.to_string(), 160.))
                .child(cell(path.to_string(), 80.))
        };
        let rows = self.cookies.iter().enumerate().map(|(ix, c)| {
            row(&c.name, &c.value, &c.domain, &c.path)
                .id(("cookie", ix))
                .aria_label(format!(
                    "{} = {} · {} · {}",
                    c.name, c.value, c.domain, c.path
                ))
                .test_support()
        });
        v_flex()
            .id("cookies")
            .test_support()
            .gap_2()
            .child(
                row("Name", "Value", "Domain", "Path")
                    .text_xs()
                    .text_color(muted),
            )
            .child(
                v_flex()
                    .id("cookie-rows")
                    .gap_1()
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .when(self.cookies.is_empty(), |el| {
                        el.child(empty_state(
                            "cookies-empty",
                            IconName::Inbox,
                            "No cookies",
                            None,
                            cx,
                        ))
                    })
                    .children(rows),
            )
            .child(
                h_flex().justify_end().child(
                    div().id("cookies-clear").test_support().child(
                        Button::new("clear")
                            .label("Clear")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                    ),
                ),
            )
    }
}
