//! The cookies dialog: what the current collection's engine holds in its
//! jar, and a form under it to add a cookie or change one.

use gpui_kit::base::actions::{Cancel, Confirm};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_http::CookieInfo;
use zinne_workspace::cookies::{expires_text, parse_expires};
use zinne_workspace::workspace::{CollectionId, Workspace};

use crate::env::current_collection;
use crate::model::WorkspaceModel;
use crate::ui::buttons::icon_button;
use crate::ui::dialog::{DialogSize, done_action_footer};
use crate::ui::empty::empty_state;

const BAD_EXPIRY: &str = "The expiry must be a date and time, like 2030-12-31 18:00";

/// Empty the jar of the current collection's engine.
pub fn clear_cookies(ws: &Workspace) {
    if let Some(open) = current_collection(ws).and_then(|c| ws.collection(c)) {
        open.engine.clear_cookies();
    }
}

/// A cookie being written.
struct CookieForm {
    /// The one this changes; `None` for a new one.
    old: Option<CookieInfo>,
    name: Entity<InputState>,
    value: Entity<InputState>,
    domain: Entity<InputState>,
    path: Entity<InputState>,
    expires: Entity<InputState>,
    subdomains: bool,
    secure: bool,
    http_only: bool,
    /// Something was changed by hand.
    dirty: bool,
    /// Why it couldn't be saved.
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

pub struct CookiesView {
    model: Entity<WorkspaceModel>,
    c: CollectionId,
    /// All in the jar.
    cookies: Vec<CookieInfo>,
    filter: Entity<InputState>,
    form: Option<CookieForm>,
    _subscriptions: Vec<Subscription>,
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
            let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
            let subscriptions = vec![
                // A run that sets cookies while the dialog is open shows up.
                cx.observe(&model, |this: &mut CookiesView, _, cx| this.refresh(cx)),
                cx.subscribe(&filter, |_, _, event, cx| {
                    if let InputEvent::Change = event {
                        cx.notify();
                    }
                }),
            ];
            let mut view = CookiesView {
                model,
                c,
                cookies: Vec::new(),
                filter,
                form: None,
                _subscriptions: subscriptions,
            };
            view.refresh(cx);
            view
        });
        let content = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let done = content.clone();
            dialog
                .title("Cookies")
                .w(DialogSize::L.width())
                .child(content.clone())
                .footer(done_action_footer())
                // Done closes the dialog itself, which gives the focus back at
                // once. A cookie someone is writing is saved, or keeps it open.
                .on_ok(move |_, window, cx| {
                    if done.update(cx, |view, cx| view.leave_form(window, cx)) {
                        window.close_dialog(cx);
                    }
                    false
                })
        });
        Some(view)
    }

    /// The cookies listed: those the filter finds.
    pub fn cookies(&self, cx: &App) -> Vec<CookieInfo> {
        let find = self.filter.read(cx).value().trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&find);
        self.cookies
            .iter()
            .filter(|c| has(&c.name) || has(&c.value) || has(&c.domain) || has(&c.path))
            .cloned()
            .collect()
    }

    /// Why the cookie in the form couldn't be saved.
    pub fn error(&self) -> Option<&str> {
        self.form.as_ref()?.error.as_deref()
    }

    /// The form's field `id`, for tests.
    pub fn field(&self, id: &str) -> Option<Entity<InputState>> {
        let form = self.form.as_ref()?;
        let field = match id {
            "name" => &form.name,
            "value" => &form.value,
            "domain" => &form.domain,
            "path" => &form.path,
            "expires" => &form.expires,
            _ => return None,
        };
        Some(field.clone())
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
        self.form.take_if(|f| f.old.is_some());
        self.refresh(cx);
        cx.notify();
    }

    fn remove(&mut self, cookie: &CookieInfo, cx: &mut Context<Self>) {
        if let Some(open) = self.model.read(cx).ws.collection(self.c) {
            open.engine.remove_cookie(cookie);
        }
        self.form.take_if(|f| f.old.as_ref() == Some(cookie));
        self.refresh(cx);
        cx.notify();
    }

    /// Write a new cookie, for the active request's host.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let host = ws
            .active_tab()
            .filter(|tab| ws.tab(*tab).is_some_and(|t| t.collection == self.c))
            .and_then(|tab| ws.request_host(tab));
        let start = CookieInfo {
            domain: host.unwrap_or_default(),
            path: "/".into(),
            ..CookieInfo::default()
        };
        self.open_form(None, start, window, cx);
    }

    fn open_form(
        &mut self,
        old: Option<CookieInfo>,
        start: CookieInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.leave_form(window, cx) {
            return;
        }
        let mut input = |text: String, hint: &'static str| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .default_value(text)
            })
        };
        let expires = match start.expires {
            Some(_) => expires_text(start.expires),
            None => String::new(),
        };
        let name = input(start.name, "Name");
        let value = input(start.value, "Value");
        let domain = input(start.domain, "example.com");
        let path = input(start.path, "/");
        let expires = input(expires, "When the session ends, or 2030-12-31 18:00");
        let subscriptions = [&name, &value, &domain, &path, &expires]
            .map(|field| {
                cx.subscribe(field, |this: &mut Self, _, event, cx| {
                    if let InputEvent::Change = event {
                        this.edited(cx, |_| {});
                    }
                })
            })
            .into();
        let first = if old.is_some() { &value } else { &name };
        first.focus_handle(cx).focus(window, cx);
        self.form = Some(CookieForm {
            old,
            name,
            value,
            domain,
            path,
            expires,
            subdomains: start.subdomains,
            secure: start.secure,
            http_only: start.http_only,
            dirty: false,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn edited(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut CookieForm)) {
        if let Some(form) = &mut self.form {
            f(form);
            form.dirty = true;
            form.error = None;
            cx.notify();
        }
    }

    /// Save what was changed in the form and close it. `false` when it can't
    /// be saved, and stays with the reason.
    fn leave_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match &self.form {
            Some(form) if form.dirty => self.save(window, cx),
            _ => {
                self.close_form(window, cx);
                true
            }
        }
    }

    fn close_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.take().is_some() {
            // The focus must stay in the dialog, for its keys.
            self.filter.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    /// Put the form's cookie in the jar and close the form.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(form) = &self.form else {
            return true;
        };
        let text = |field: &Entity<InputState>| field.read(cx).value().to_string();
        let expires =
            parse_expires(&text(&form.expires)).map_err(|()| SharedString::from(BAD_EXPIRY));
        let saved = expires.and_then(|expires| {
            let cookie = CookieInfo {
                name: text(&form.name),
                value: text(&form.value),
                domain: text(&form.domain),
                subdomains: form.subdomains,
                path: text(&form.path),
                expires,
                secure: form.secure,
                http_only: form.http_only,
            };
            let Some(open) = self.model.read(cx).ws.collection(self.c) else {
                return Err("The collection was closed".into());
            };
            open.engine
                .set_cookie(&cookie, form.old.as_ref())
                .map_err(|e| SharedString::from(e.to_string()))
        });
        match saved {
            Ok(_) => {
                self.refresh(cx);
                self.close_form(window, cx);
                true
            }
            Err(error) => {
                if let Some(form) = &mut self.form {
                    form.error = Some(error);
                }
                cx.notify();
                false
            }
        }
    }

    fn render_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, hover, active) = (theme.muted_foreground, theme.list_hover, theme.list_active);
        let shown = self.cookies(cx);
        let editing = self.form.as_ref().and_then(|f| f.old.clone());
        let rows: Vec<_> = shown
            .iter()
            .enumerate()
            .map(|(ix, c)| {
                let on = editing.as_ref() == Some(c);
                let (open, gone) = (c.clone(), c.clone());
                let delete = icon_button("button", IconName::Delete, "Delete Cookie").on_click(
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.remove(&gone, cx)
                    }),
                );
                columns(
                    &c.name,
                    &c.value,
                    &domain_text(c),
                    &c.path,
                    &expires_text(c.expires),
                    &flags(c),
                )
                .id(("cookie", ix))
                .aria_label(cookie_label(c))
                .test_support()
                .px_1()
                .rounded_sm()
                .cursor_pointer()
                .when(on, |el| el.bg(active))
                .when(!on, |el| el.hover(|s| s.bg(hover)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_form(Some(open.clone()), open.clone(), window, cx)
                }))
                .child(
                    div()
                        .id(("cookie-delete", ix))
                        .test_support()
                        .w(px(24.))
                        .flex_none()
                        .child(delete),
                )
            })
            .collect();
        let empty = match (rows.is_empty(), self.cookies.is_empty()) {
            (true, true) => Some("No cookies"),
            (true, false) => Some("No cookie matches the filter"),
            _ => None,
        };
        let height = if self.form.is_some() { 220. } else { 400. };
        v_flex()
            .gap_1()
            .child(
                columns("Name", "Value", "Domain", "Path", "Expires", "Flags")
                    .px_1()
                    .text_xs()
                    .text_color(muted)
                    .child(div().w(px(24.)).flex_none()),
            )
            .child(
                v_flex()
                    .id("cookie-rows")
                    .gap_0p5()
                    .text_sm()
                    .max_h(px(height))
                    .overflow_y_scroll()
                    .when_some(empty, |el, text| {
                        el.child(empty_state(
                            "cookies-empty",
                            IconName::Inbox,
                            text,
                            None,
                            cx,
                        ))
                    })
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_form(&self, form: &CookieForm, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, danger) = (theme.border, theme.danger);
        let field = |id: &'static str, label: &'static str, input: &Entity<InputState>| {
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(div().w(px(64.)).flex_none().text_sm().child(label))
                .child(
                    div()
                        .id(id)
                        .aria_label(label)
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).small()),
                )
        };
        type Set = fn(&mut CookieForm, bool);
        let check = |id: &'static str, label: &'static str, on: bool, set: Set| {
            div().id(id).test_support().child(
                Checkbox::new("box")
                    .small()
                    .label(label)
                    .checked(on)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edited(cx, |f| set(f, on))
                    })),
            )
        };
        let checks = h_flex()
            .flex_1()
            .min_w_0()
            .gap_4()
            .child(check(
                "cookie-subdomains",
                "Subdomains too",
                form.subdomains,
                |f, on| f.subdomains = on,
            ))
            .child(check("cookie-secure", "Secure", form.secure, |f, on| {
                f.secure = on
            }))
            .child(check(
                "cookie-http-only",
                "HttpOnly",
                form.http_only,
                |f, on| f.http_only = on,
            ));
        let fields = v_flex()
            .gap_2()
            // Enter saves the cookie and leaves the dialog open.
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.save(window, cx);
            }))
            .child(
                h_flex()
                    .gap_4()
                    .child(field("cookie-name", "Name", &form.name))
                    .child(field("cookie-value", "Value", &form.value)),
            )
            .child(
                h_flex()
                    .gap_4()
                    .child(field("cookie-domain", "Domain", &form.domain))
                    .child(field("cookie-path", "Path", &form.path)),
            )
            .child(
                h_flex()
                    .gap_4()
                    .child(field("cookie-expires", "Expires", &form.expires))
                    .child(checks),
            );
        v_flex()
            .id("cookie-form")
            .test_support()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(border)
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.close_form(window, cx)))
            .child(fields)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(danger)
                            .children(form.error.clone().map(|error| {
                                div()
                                    .id("cookie-error")
                                    .aria_label(error.clone())
                                    .test_support()
                                    .child(error)
                            })),
                    )
                    .child(
                        div().id("cookie-cancel").test_support().child(
                            Button::new("button")
                                .label("Cancel")
                                .small()
                                .ghost()
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.close_form(window, cx)),
                                ),
                        ),
                    )
                    .child(
                        div().id("cookie-save").test_support().child(
                            Button::new("button")
                                .label(match form.old {
                                    Some(_) => "Save Cookie",
                                    None => "Add Cookie",
                                })
                                .small()
                                .primary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(window, cx);
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }
}

fn domain_text(c: &CookieInfo) -> String {
    match c.subdomains {
        true => format!(".{}", c.domain),
        false => c.domain.clone(),
    }
}

fn flags(c: &CookieInfo) -> String {
    let flags = [(c.secure, "Secure"), (c.http_only, "HttpOnly")];
    let on: Vec<_> = flags.iter().filter(|f| f.0).map(|f| f.1).collect();
    on.join(", ")
}

fn cookie_label(c: &CookieInfo) -> String {
    let mut parts = vec![
        format!("{} = {}", c.name, c.value),
        domain_text(c),
        c.path.clone(),
        expires_text(c.expires),
    ];
    parts.extend(Some(flags(c)).filter(|f| !f.is_empty()));
    parts.join(" · ")
}

/// A row of the list.
fn columns(
    name: &str,
    value: &str,
    domain: &str,
    path: &str,
    expires: &str,
    flags: &str,
) -> gpui_kit::Div {
    let cell = |text: &str, width: f32| {
        div()
            .w(px(width))
            .flex_none()
            .truncate()
            .child(text.to_string())
    };
    h_flex()
        .gap_2()
        .child(cell(name, 160.))
        .child(div().flex_1().min_w_0().truncate().child(value.to_string()))
        .child(cell(domain, 170.))
        .child(cell(path, 80.))
        .child(cell(expires, 145.))
        .child(cell(flags, 130.))
}

impl Render for CookiesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form.as_ref().map(|form| self.render_form(form, cx));
        v_flex()
            .id("cookies")
            .test_support()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("cookies-filter")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.filter).small()),
                    )
                    .child(
                        div().id("cookies-clear").test_support().child(
                            Button::new("clear")
                                .label("Delete All")
                                .small()
                                .ghost()
                                .disabled(self.cookies.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                        ),
                    )
                    .child(
                        div().id("cookies-add").test_support().child(
                            Button::new("add")
                                .icon(IconName::Plus)
                                .label("New Cookie")
                                .small()
                                .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                        ),
                    ),
            )
            .child(self.render_rows(cx))
            .children(form)
    }
}
