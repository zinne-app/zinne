//! The Auth sub-tab: a type select and the fields of that type. For OAuth
//! 2.0 also a grant select, the token status line and the Get new token and
//! Clear token buttons; the request view that hosts the editor feeds the
//! status and acts on the buttons ([`TokenAction`]).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, IndexPath, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_core::inherit::InheritLevel;
use zinne_core::model::{ApiKeyLocation, Auth, AwsSigV4, ClientAuth, OAuth2, OAuth2Grant};
use zinne_runner::{DEFAULT_REDIRECT_URI, TokenStatus};
use zinne_workspace::sent_mask::MASK;

use super::choice::{Choice, label_of};

/// The auth types: the id the file stores and the name the select shows.
pub const AUTH_KINDS: [Choice; 8] = [
    Choice::new("inherit", "Inherit"),
    Choice::new("none", "No Auth"),
    Choice::new("bearer", "Bearer Token"),
    Choice::new("basic", "Basic Auth"),
    Choice::new("digest", "Digest Auth"),
    Choice::new("apikey", "API Key"),
    Choice::new("oauth2", "OAuth 2.0"),
    Choice::new("aws-sigv4", "AWS Signature"),
];

/// AWS Signature's fields: label and placeholder. Plain, like the token:
/// the keys normally are `{{var}}` references.
const AWS_FIELDS: [(&str, &str); 5] = [
    ("Access key", "{{awsAccessKeyId}}"),
    ("Secret key", "{{awsSecretAccessKey}}"),
    ("Session token", "Optional"),
    ("Region", "us-east-1"),
    ("Service", "execute-api, s3, dynamodb, …"),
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
        Auth::Digest { .. } => "digest",
        Auth::AwsSigV4(_) => "aws-sigv4",
    }
}

/// The OAuth 2.0 grants: the id the file stores and the name the select shows.
const GRANTS: [Choice; 3] = [
    Choice::new("client_credentials", "Client credentials"),
    Choice::new("authorization_code", "Authorization code"),
    Choice::new("password", "Password"),
];

const CLIENT_SECRET: &str = "Client Secret";
const PUBLIC_CLIENT_SECRET: &str = "Optional for public clients";

/// What the OAuth 2.0 buttons ask the hosting view to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenAction {
    /// Run the grant now, ignoring cached tokens.
    Get,
    /// Drop the access and refresh token.
    Clear,
}

/// The token status line's text for `status`.
pub fn token_status_text(status: &TokenStatus) -> String {
    const REFRESH: &str = " · refresh token held";
    match status {
        TokenStatus::None => "No token".to_string(),
        TokenStatus::SigningIn => "Signing in in your browser…".to_string(),
        TokenStatus::RefreshOnly => "Token expired · refresh token held".to_string(),
        TokenStatus::Held {
            expires_in,
            refresh_token,
        } => {
            // Whole minutes, to the nearest one.
            let held = match expires_in.map(|d| d.as_secs()) {
                Some(secs) if secs < 60 => "Token expires in < 1 min".to_string(),
                Some(secs) => format!("Token expires in {} min", (secs + 30) / 60),
                None => "Token held (no expiry given)".to_string(),
            };
            if *refresh_token { held + REFRESH } else { held }
        }
    }
}

/// A secret field as an inheriting request shows it: a `{{var}}` reference
/// as written, a literal value masked.
fn shown_secret(text: &str) -> String {
    if text.is_empty() || text.contains("{{") {
        text.to_string()
    } else {
        MASK.to_string()
    }
}

/// Inherited OAuth 2.0 settings as read-only rows: label and value, in the
/// order the editor shows the fields.
pub fn oauth2_rows(o: &OAuth2) -> Vec<(&'static str, String)> {
    let mut rows = vec![("Grant type", label_of(&GRANTS, o.grant.id()).to_string())];
    let token_url = ("Token URL", o.token_url.clone());
    let client_id = ("Client ID", o.client_id.clone());
    let client_secret = ("Client Secret", shown_secret(&o.client_secret));
    let scope = ("Scope", o.scope.clone());
    match &o.grant {
        OAuth2Grant::ClientCredentials => {
            rows.extend([token_url, client_id, client_secret, scope]);
        }
        OAuth2Grant::AuthorizationCode {
            auth_url,
            redirect_uri,
            pkce,
        } => rows.extend([
            ("Auth URL", auth_url.clone()),
            token_url,
            client_id,
            client_secret,
            scope,
            ("Redirect URI", redirect_uri.clone()),
            ("PKCE", if *pkce { "On" } else { "Off" }.to_string()),
        ]),
        OAuth2Grant::Password { username, password } => rows.extend([
            token_url,
            client_id,
            client_secret,
            ("Username", username.clone()),
            ("Password", shown_secret(password)),
            scope,
        ]),
    }
    let place = match o.client_auth {
        ClientAuth::Basic => "basic",
        ClientAuth::Body => "body",
    };
    rows.push((
        "Send credentials",
        label_of(&CLIENT_AUTHS, place).to_string(),
    ));
    rows
}

/// An empty grant of type `id`.
fn empty_grant(id: &str) -> OAuth2Grant {
    match id {
        "authorization_code" => OAuth2Grant::AuthorizationCode {
            auth_url: String::new(),
            redirect_uri: String::new(),
            pkce: true,
        },
        "password" => OAuth2Grant::Password {
            username: String::new(),
            password: String::new(),
        },
        _ => OAuth2Grant::ClientCredentials,
    }
}

/// The redirect URI to register for `redirect_uri` (empty means the
/// default): port 0 means any port, so it is shown without one.
fn redirect_to_register(redirect_uri: &str) -> String {
    let uri = match redirect_uri.trim() {
        "" => DEFAULT_REDIRECT_URI,
        uri => uri,
    };
    let after_scheme = uri.find("://").map_or(0, |i| i + 3);
    let authority_end = uri[after_scheme..]
        .find(['/', '?', '#'])
        .map_or(uri.len(), |i| after_scheme + i);
    match uri[after_scheme..authority_end].strip_suffix(":0") {
        Some(host) => format!(
            "{}{host}{} (any port)",
            &uri[..after_scheme],
            &uri[authority_end..]
        ),
        None => uri.to_string(),
    }
}

/// The note under the OAuth 2.0 fields.
fn oauth2_note(o: &OAuth2) -> String {
    match &o.grant {
        OAuth2Grant::ClientCredentials => "Client credentials grant. The token is fetched \
             before sending, kept in memory until it expires, and never saved."
            .to_string(),
        OAuth2Grant::AuthorizationCode { redirect_uri, .. } => format!(
            "Sign in happens in your browser. Register {} as a redirect URI with the \
             provider. Tokens are kept in memory until Zinne quits.",
            redirect_to_register(redirect_uri)
        ),
        OAuth2Grant::Password { .. } => "The username and password are sent to the token \
             URL. Tokens are kept in memory until Zinne quits."
            .to_string(),
    }
}

/// The note under the fields of the types worked out while sending.
fn sending_note(auth: &Auth) -> Option<&'static str> {
    match auth {
        Auth::Digest { .. } => Some(
            "The request is sent once without credentials, then again with the answer to \
             the server's challenge. The password itself is never sent.",
        ),
        Auth::AwsSigV4(_) => Some(
            "Signs the request with AWS Signature Version 4 as it is sent. The secret key \
             itself is never sent. The session token is only for temporary credentials.",
        ),
        _ => None,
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
        "digest" => Auth::Digest {
            username: String::new(),
            password: String::new(),
        },
        "aws-sigv4" => Auth::AwsSigV4(AwsSigV4::default()),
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
    grant: Entity<SelectState<Vec<Choice>>>,
    auth_url: Entity<InputState>,
    redirect_uri: Entity<InputState>,
    /// AWS Signature's fields, in the order of [`AwsSigV4::texts`].
    aws: [Entity<InputState>; 5],
    /// The OAuth 2.0 token status line, `None` when the effective auth
    /// isn't OAuth 2.0. Set by the hosting view.
    token_status: Option<SharedString>,
    /// What the editor holds: the last auth emitted or set.
    auth: Auth,
    /// The auth an inheriting request gets, and where from.
    inherited: Option<(Auth, InheritLevel)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Auth> for AuthEditor {}
impl EventEmitter<TokenAction> for AuthEditor {}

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
        let client_secret = input(CLIENT_SECRET, window, cx);
        let scope = input("Space-separated scopes (optional)", window, cx);
        let client_auth = cx.new(|cx| {
            SelectState::new(
                CLIENT_AUTHS.to_vec(),
                Some(IndexPath::default()),
                window,
                cx,
            )
        });
        let grant =
            cx.new(|cx| SelectState::new(GRANTS.to_vec(), Some(IndexPath::default()), window, cx));
        let auth_url = input("https://auth.example.com/authorize", window, cx);
        let redirect_uri = input(DEFAULT_REDIRECT_URI, window, cx);
        let aws = AWS_FIELDS.map(|(_, placeholder)| input(placeholder, window, cx));
        let mut subscriptions = vec![
            cx.subscribe_in(&grant, window, |this, _, event, window, cx| {
                if let SelectEvent::Confirm(Some(grant)) = event {
                    this.choose_grant(grant, window, cx);
                }
            }),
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
            &auth_url,
            &redirect_uri,
        ]
        .into_iter()
        .chain(&aws)
        {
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
            grant,
            auth_url,
            redirect_uri,
            aws,
            token_status: None,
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

    /// The OAuth 2.0 settings an inheriting request gets; `None` with its
    /// own auth or another inherited type.
    fn inherited_oauth2(&self) -> Option<&OAuth2> {
        match (&self.auth, &self.inherited) {
            (Auth::Inherit, Some((Auth::OAuth2(o), _))) => Some(o),
            _ => None,
        }
    }

    /// The read-only rows of inherited OAuth 2.0 settings (see
    /// [`oauth2_rows`]); empty unless the request inherits OAuth 2.0.
    pub fn inherited_oauth2_rows(&self) -> Vec<(&'static str, String)> {
        self.inherited_oauth2().map(oauth2_rows).unwrap_or_default()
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
            Auth::Basic { .. } | Auth::Digest { .. } => {
                vec![("Username", &self.username), ("Password", &self.password)]
            }
            Auth::AwsSigV4(_) => AWS_FIELDS
                .iter()
                .zip(&self.aws)
                .map(|((label, _), input)| (*label, input))
                .collect(),
            Auth::ApiKey { .. } => vec![("Key", &self.key), ("Value", &self.value)],
            Auth::OAuth2(ref o) => {
                let token_url = ("Token URL", &self.token_url);
                let client_id = ("Client ID", &self.client_id);
                let client_secret = ("Client Secret", &self.client_secret);
                let scope = ("Scope", &self.scope);
                match o.grant {
                    OAuth2Grant::ClientCredentials => {
                        vec![token_url, client_id, client_secret, scope]
                    }
                    OAuth2Grant::AuthorizationCode { .. } => vec![
                        ("Auth URL", &self.auth_url),
                        token_url,
                        client_id,
                        client_secret,
                        scope,
                        ("Redirect URI", &self.redirect_uri),
                    ],
                    OAuth2Grant::Password { .. } => vec![
                        token_url,
                        client_id,
                        client_secret,
                        ("Username", &self.username),
                        ("Password", &self.password),
                        scope,
                    ],
                }
            }
        }
    }

    /// The OAuth 2.0 token status line, `None` when not shown.
    pub fn token_status(&self) -> Option<&str> {
        self.token_status.as_deref()
    }

    /// Show `status` as the token status line, or hide it with `None`.
    pub fn set_token_status(&mut self, status: Option<String>, cx: &mut Context<Self>) {
        let status = status.map(SharedString::from);
        if self.token_status != status {
            self.token_status = status;
            cx.notify();
        }
    }

    /// Ask the hosting view to run the grant now (Get new token).
    pub fn get_token(&mut self, cx: &mut Context<Self>) {
        cx.emit(TokenAction::Get);
    }

    /// Ask the hosting view to drop the tokens (Clear token).
    pub fn clear_token(&mut self, cx: &mut Context<Self>) {
        cx.emit(TokenAction::Clear);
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
            Auth::AwsSigV4(a) => {
                for (input, text) in self.aws.iter().zip(a.texts()) {
                    set(input, text);
                }
            }
            Auth::Basic { username, password } | Auth::Digest { username, password } => {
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
                match &o.grant {
                    OAuth2Grant::ClientCredentials => {}
                    OAuth2Grant::AuthorizationCode {
                        auth_url,
                        redirect_uri,
                        ..
                    } => {
                        set(&self.auth_url, auth_url);
                        set(&self.redirect_uri, redirect_uri);
                    }
                    OAuth2Grant::Password { username, password } => {
                        set(&self.username, username);
                        set(&self.password, password);
                    }
                }
                self.client_auth
                    .update(cx, |s, cx| s.set_selected_value(&place, window, cx));
                let id = o.grant.id();
                self.grant
                    .update(cx, |s, cx| s.set_selected_value(&id, window, cx));
                let secret = match o.grant {
                    OAuth2Grant::AuthorizationCode { .. } => PUBLIC_CLIENT_SECRET,
                    _ => CLIENT_SECRET,
                };
                self.client_secret
                    .update(cx, |s, cx| s.set_placeholder(secret, window, cx));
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

    /// Switch the OAuth 2.0 grant to `grant` (an id of [`GRANTS`]), keeping
    /// the shared fields and starting the grant's own empty. Picking the
    /// current grant, or any grant when the auth isn't OAuth 2.0, changes
    /// nothing.
    pub fn choose_grant(&mut self, grant: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Auth::OAuth2(o) = &self.auth else {
            return;
        };
        if o.grant.id() == grant {
            return;
        }
        let auth = Auth::OAuth2(OAuth2 {
            grant: empty_grant(grant),
            ..o.clone()
        });
        self.set_auth(&auth, window, cx);
        cx.emit(auth);
    }

    /// Turn PKCE on or off for the authorization code grant.
    pub fn set_pkce(&mut self, on: bool, cx: &mut Context<Self>) {
        let Auth::OAuth2(OAuth2 {
            grant: OAuth2Grant::AuthorizationCode { pkce, .. },
            ..
        }) = &mut self.auth
        else {
            return;
        };
        if *pkce != on {
            *pkce = on;
            cx.emit(self.auth.clone());
            cx.notify();
        }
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
            Auth::Digest { .. } => Auth::Digest {
                username: text(&self.username),
                password: text(&self.password),
            },
            Auth::AwsSigV4(_) => {
                let [access_key, secret_key, session_token, region, service] =
                    self.aws.each_ref().map(text);
                Auth::AwsSigV4(AwsSigV4 {
                    access_key,
                    secret_key,
                    session_token,
                    region,
                    service,
                })
            }
            Auth::ApiKey { .. } => Auth::ApiKey {
                key: text(&self.key),
                value: text(&self.value),
                location: match self.location.read(cx).selected_value() {
                    Some(&"query") => ApiKeyLocation::Query,
                    _ => ApiKeyLocation::Header,
                },
            },
            Auth::OAuth2(ref o) => Auth::OAuth2(OAuth2 {
                grant: match o.grant {
                    OAuth2Grant::ClientCredentials => OAuth2Grant::ClientCredentials,
                    OAuth2Grant::AuthorizationCode { pkce, .. } => OAuth2Grant::AuthorizationCode {
                        auth_url: text(&self.auth_url),
                        redirect_uri: text(&self.redirect_uri),
                        pkce,
                    },
                    OAuth2Grant::Password { .. } => OAuth2Grant::Password {
                        username: text(&self.username),
                        password: text(&self.password),
                    },
                },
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
        let oauth2 = match &self.auth {
            Auth::OAuth2(o) => Some(o.clone()),
            _ => None,
        };
        let grant = oauth2.as_ref().map(|o| label_of(&GRANTS, o.grant.id()));
        let pkce = oauth2.as_ref().and_then(|o| match o.grant {
            OAuth2Grant::AuthorizationCode { pkce, .. } => Some(pkce),
            _ => None,
        });
        let inherited = self.inherited_oauth2().map(|o| {
            let rows = oauth2_rows(o)
                .into_iter()
                .enumerate()
                .map(|(ix, (label, value))| {
                    h_flex()
                        .id(("auth-inherited-field", ix))
                        .aria_label(SharedString::from(format!("{label}: {value}")))
                        .test_support()
                        .gap_2()
                        .text_color(muted)
                        .child(div().w(px(120.)).flex_none().child(label))
                        .child(div().flex_1().child(value))
                });
            let note = SharedString::from(oauth2_note(o));
            v_flex().gap_2().children(rows).child(
                div()
                    .id("auth-oauth2-note")
                    .aria_label(note.clone())
                    .test_support()
                    .text_color(muted)
                    .child(note),
            )
        });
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
            .children(inherited)
            .when_some(grant, |el, grant| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(120.)).flex_none().child("Grant type"))
                        .child(
                            div()
                                .id("auth-grant")
                                .aria_label(grant)
                                .test_support()
                                .w(px(200.))
                                .child(Select::new(&self.grant).small()),
                        ),
                )
            })
            .children(fields)
            .when_some(pkce, |el, pkce| {
                el.child(
                    h_flex().gap_2().child(div().w(px(120.)).flex_none()).child(
                        Checkbox::new("auth-pkce")
                            .small()
                            .label("PKCE")
                            .checked(pkce)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_pkce(*checked, cx)
                            })),
                    ),
                )
            })
            .when(api_key, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(120.)).flex_none().child("Add to"))
                        .child(div().w(px(200.)).child(Select::new(&self.location).small())),
                )
            })
            .when_some(sending_note(&self.auth), |el, note| {
                el.child(
                    div()
                        .id("auth-note")
                        .aria_label(note)
                        .test_support()
                        .text_color(muted)
                        .child(note),
                )
            })
            .when_some(oauth2, |el, o| {
                let note = SharedString::from(oauth2_note(&o));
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
                .child(
                    div()
                        .id("auth-oauth2-note")
                        .aria_label(note.clone())
                        .test_support()
                        .text_color(muted)
                        .child(note),
                )
            })
            .when_some(self.token_status.clone(), |el, status| {
                // The status on a line of its own (it can be long, and an
                // error longer still) so the buttons always fit.
                el.child(
                    div()
                        .id("auth-token-status")
                        .aria_label(status.clone())
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .text_color(muted)
                        .child(status),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div().id("auth-get-token").test_support().flex_none().child(
                                Button::new("get-token")
                                    .label("Get new token")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| this.get_token(cx))),
                            ),
                        )
                        .child(
                            div()
                                .id("auth-clear-token")
                                .test_support()
                                .flex_none()
                                .child(
                                    Button::new("clear-token")
                                        .label("Clear token")
                                        .small()
                                        .ghost()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.clear_token(cx)),
                                        ),
                                ),
                        ),
                )
            })
    }
}
