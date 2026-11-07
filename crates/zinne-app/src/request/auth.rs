//! The Auth sub-tab: a type select and the fields of that type.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, IndexPath, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_core::inherit::InheritLevel;
use zinne_core::model::{ApiKeyLocation, Auth, ClientAuth, OAuth2};

use super::choice::{Choice, label_of};

/// The auth types: the id the file stores and the name the select shows.
pub const AUTH_KINDS: [Choice; 6] = [
    Choice::new("inherit", "Inherit"),
    Choice::new("none", "No Auth"),
    Choice::new("bearer", "Bearer Token"),
    Choice::new("basic", "Basic Auth"),
    Choice::new("apikey", "API Key"),
    Choice::new("oauth2", "OAuth 2.0"),
];

const LOCATIONS: [Choice; 2] = [
    Choice::new("header", "Header"),
    Choice::new("query", "Query Param"),
];

/// Where OAuth 2.0 sends the client ID and secret.
const CLIENT_AUTHS: [Choice; 2] = [
    Choice::new("basic", "Basic Auth header"),
    Choice::new("body", "Request body"),
];

/// The select's name for the auth's type.
pub fn auth_kind(auth: &Auth) -> &'static str {
    match auth {
        Auth::Inherit => "inherit",
        Auth::None => "none",
        Auth::Bearer { .. } => "bearer",
        Auth::Basic { .. } => "basic",
        Auth::ApiKey { .. } => "apikey",
        Auth::OAuth2(_) => "oauth2",
    }
}

/// The name the select shows for the auth's type, e.g. `Bearer Token`.
pub fn auth_label(auth: &Auth) -> &'static str {
    label_of(&AUTH_KINDS, auth_kind(auth))
}

/// What an inheriting request shows: `Inherited from <level>: <type>`.
pub fn inherit_note(auth: &Auth, level: &InheritLevel) -> String {
    format!("Inherited from {}: {}", level.label(), auth_label(auth))
}

/// An empty auth of type `kind`: switching type keeps nothing of the old one.
fn empty_auth(kind: &str) -> Auth {
    match kind {
        "none" => Auth::None,
        "bearer" => Auth::Bearer {
            token: String::new(),
        },
        "basic" => Auth::Basic {
            username: String::new(),
            password: String::new(),
        },
        "apikey" => Auth::ApiKey {
            key: String::new(),
            value: String::new(),
            location: ApiKeyLocation::Header,
        },
        "oauth2" => Auth::OAuth2(OAuth2::default()),
        _ => Auth::Inherit,
    }
}

pub struct AuthEditor {
    kind: Entity<SelectState<Vec<Choice>>>,
    token: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    key: Entity<InputState>,
    value: Entity<InputState>,
    location: Entity<SelectState<Vec<Choice>>>,
    token_url: Entity<InputState>,
    client_id: Entity<InputState>,
    client_secret: Entity<InputState>,
    scope: Entity<InputState>,
    client_auth: Entity<SelectState<Vec<Choice>>>,
    /// What the editor holds: the last auth emitted or set.
    auth: Auth,
    /// The auth an inheriting request gets, and where from.
    inherited: Option<(Auth, InheritLevel)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Auth> for AuthEditor {}

impl AuthEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kind = cx.new(|cx| {
            SelectState::new(AUTH_KINDS.to_vec(), Some(IndexPath::default()), window, cx)
        });
        let location = cx
            .new(|cx| SelectState::new(LOCATIONS.to_vec(), Some(IndexPath::default()), window, cx));
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        // The token and the API key value stay plain: they normally hold a
        // `{{var}}` reference, and the secret itself is masked where it lives.
        let token = input("Token", window, cx);
        let username = input("Username", window, cx);
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });
        let key = input("Key", window, cx);
        let value = input("Value", window, cx);
        // Plain like the token: normally `{{clientSecret}}`.
        let token_url = input("https://auth.example.com/oauth/token", window, cx);
        let client_id = input("Client ID", window, cx);
        let client_secret = input("Client Secret", window, cx);
        let scope = input("Space-separated scopes (optional)", window, cx);
        let client_auth = cx.new(|cx| {
            SelectState::new(
                CLIENT_AUTHS.to_vec(),
                Some(IndexPath::default()),
                window,
                cx,
            )
        });
        let mut subscriptions = vec![
            cx.subscribe_in(&kind, window, |this, _, event, window, cx| {
                let SelectEvent::Confirm(Some(kind)) = event else {
                    return;
                };
                this.choose_kind(kind, window, cx);
            }),
            cx.subscribe(&location, |this, _, event, cx| {
                if let SelectEvent::Confirm(Some(_)) = event {
                    this.fields_changed(cx);
                }
            }),
            cx.subscribe(&client_auth, |this, _, event, cx| {
                if let SelectEvent::Confirm(Some(_)) = event {
                    this.fields_changed(cx);
                }
            }),
        ];
        for field in [
            &token,
            &username,
            &password,
            &key,
            &value,
            &token_url,
            &client_id,
            &client_secret,
            &scope,
        ] {
            subscriptions.push(cx.subscribe(field, |this, _, event, cx| {
                if let InputEvent::Change = event {
                    this.fields_changed(cx);
                }
            }));
        }
        AuthEditor {
            kind,
            token,
            username,
            password,
            key,
            value,
            location,
            token_url,
            client_id,
            client_secret,
            scope,
            client_auth,
            auth: Auth::Inherit,
            inherited: None,
            _subscriptions: subscriptions,
        }
    }

    /// The auth the editor holds.
    pub fn auth(&self) -> &Auth {
        &self.auth
    }

    /// The type the select shows.
    pub fn kind_name(&self, cx: &App) -> Option<String> {
        self.kind.read(cx).selected_value().map(|k| k.to_string())
    }

    /// The note an inheriting request shows; `None` with its own auth.
    pub fn inherit_note(&self) -> Option<String> {
        match (&self.auth, &self.inherited) {
            (Auth::Inherit, Some((auth, level))) => Some(inherit_note(auth, level)),
            _ => None,
        }
    }

    /// The text fields the current type shows: label and value.
    pub fn visible_fields(&self, cx: &App) -> Vec<(&'static str, String)> {
        self.fields()
            .into_iter()
            .map(|(label, input)| (label, input.read(cx).value().to_string()))
            .collect()
    }

    /// Whether the password shows as dots.
    pub fn password_masked(&self, cx: &App) -> bool {
        self.password.read(cx).presentation().is_masked()
    }

    fn fields(&self) -> Vec<(&'static str, &Entity<InputState>)> {
        match self.auth {
            Auth::Inherit | Auth::None => Vec::new(),
            Auth::Bearer { .. } => vec![("Token", &self.token)],
            Auth::Basic { .. } => vec![("Username", &self.username), ("Password", &self.password)],
            Auth::ApiKey { .. } => vec![("Key", &self.key), ("Value", &self.value)],
            Auth::OAuth2(_) => vec![
                ("Token URL", &self.token_url),
                ("Client ID", &self.client_id),
                ("Client Secret", &self.client_secret),
                ("Scope", &self.scope),
            ],
        }
    }

    /// Show `auth`. Emits nothing.
    pub fn set_auth(&mut self, auth: &Auth, window: &mut Window, cx: &mut Context<Self>) {
        self.auth = auth.clone();
        let kind = auth_kind(auth);
        self.kind
            .update(cx, |s, cx| s.set_selected_value(&kind, window, cx));
        let mut set = |input: &Entity<InputState>, text: &str| {
            let text = text.to_string();
            input.update(cx, |s, cx| s.set_value(text, window, cx));
        };
        match auth {
            Auth::Inherit | Auth::None => {}
            Auth::Bearer { token } => set(&self.token, token),
            Auth::Basic { username, password } => {
                set(&self.username, username);
                set(&self.password, password);
            }
            Auth::ApiKey {
                key,
                value,
                location,
            } => {
                set(&self.key, key);
                set(&self.value, value);
                let location = match location {
                    ApiKeyLocation::Header => "header",
                    ApiKeyLocation::Query => "query",
                };
                self.location
                    .update(cx, |s, cx| s.set_selected_value(&location, window, cx));
            }
            Auth::OAuth2(o) => {
                set(&self.token_url, &o.token_url);
                set(&self.client_id, &o.client_id);
                set(&self.client_secret, &o.client_secret);
                set(&self.scope, &o.scope);
                let place = match o.client_auth {
                    ClientAuth::Basic => "basic",
                    ClientAuth::Body => "body",
                };
                self.client_auth
                    .update(cx, |s, cx| s.set_selected_value(&place, window, cx));
            }
        }
        cx.notify();
    }

    /// The auth an inheriting request gets, and where it comes from.
    pub fn set_inherited(
        &mut self,
        inherited: Option<(Auth, InheritLevel)>,
        cx: &mut Context<Self>,
    ) {
        if self.inherited != inherited {
            self.inherited = inherited;
            cx.notify();
        }
    }

    /// Switch to type `kind` with empty fields, keeping nothing of the old
    /// type. Picking the current type changes nothing.
    pub fn choose_kind(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) {
        if kind == auth_kind(&self.auth) {
            return;
        }
        let auth = empty_auth(kind);
        self.set_auth(&auth, window, cx);
        cx.emit(auth);
    }

    fn fields_changed(&mut self, cx: &mut Context<Self>) {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let auth = match self.auth {
            Auth::Inherit => Auth::Inherit,
            Auth::None => Auth::None,
            Auth::Bearer { .. } => Auth::Bearer {
                token: text(&self.token),
            },
            Auth::Basic { .. } => Auth::Basic {
                username: text(&self.username),
                password: text(&self.password),
            },
            Auth::ApiKey { .. } => Auth::ApiKey {
                key: text(&self.key),
                value: text(&self.value),
                location: match self.location.read(cx).selected_value() {
                    Some(&"query") => ApiKeyLocation::Query,
                    _ => ApiKeyLocation::Header,
                },
            },
            Auth::OAuth2(ref o) => Auth::OAuth2(OAuth2 {
                // The editor only builds client credentials until it grows
                // the other grants; keep whatever it was given.
                grant: o.grant.clone(),
                token_url: text(&self.token_url),
                client_id: text(&self.client_id),
                client_secret: text(&self.client_secret),
                scope: text(&self.scope),
                client_auth: match self.client_auth.read(cx).selected_value() {
                    Some(&"body") => ClientAuth::Body,
                    _ => ClientAuth::Basic,
                },
            }),
        };
        if auth != self.auth {
            self.auth = auth.clone();
            cx.emit(auth);
        }
    }
}

impl Render for AuthEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let fields: Vec<_> = self
            .fields()
            .into_iter()
            .enumerate()
            .map(|(ix, (label, input))| {
                // The password is masked, with a button to reveal it.
                let password = *input == self.password;
                h_flex()
                    .gap_2()
                    .child(div().w(px(120.)).flex_none().child(label))
                    .child(
                        div()
                            .id(("auth-field", ix))
                            .aria_label(label)
                            .test_support()
                            .flex_1()
                            .child(
                                Input::new(input)
                                    .small()
                                    .when(password, |i| i.mask_toggle()),
                            ),
                    )
            })
            .collect();
        let api_key = matches!(self.auth, Auth::ApiKey { .. });
        let oauth2 = matches!(self.auth, Auth::OAuth2(_));
        v_flex()
            .id("auth")
            .gap_2()
            .child(
                div()
                    .id("auth-kind")
                    .aria_label(auth_label(&self.auth))
                    .test_support()
                    .w(px(200.))
                    .child(Select::new(&self.kind).small()),
            )
            .when_some(self.inherit_note(), |el, note| {
                let note = SharedString::from(note);
                el.child(
                    div()
                        .id("auth-inherit")
                        .aria_label(note.clone())
                        .test_support()
                        .text_color(muted)
                        .child(note),
                )
            })
            .children(fields)
            .when(api_key, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(120.)).flex_none().child("Add to"))
                        .child(div().w(px(200.)).child(Select::new(&self.location).small())),
                )
            })
            .when(oauth2, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(120.)).flex_none().child("Send credentials"))
                        .child(
                            div()
                                .id("auth-client-auth")
                                .test_support()
                                .w(px(200.))
                                .child(Select::new(&self.client_auth).small()),
                        ),
                )
                .child(div().id("auth-oauth2-note").text_color(muted).child(
                    "Client credentials grant. The token is fetched before sending, \
                             kept in memory until it expires, and never saved.",
                ))
            })
    }
}
