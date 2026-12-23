use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Method {
    #[default]
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
    /// Not an HTTP method: the request opens a WebSocket (its handshake is a
    /// `GET`).
    WebSocket,
    /// Not one either: the request calls a gRPC method (as a `POST`).
    Grpc,
    Custom(String),
}

impl Method {
    /// The methods with their own variant, in menu order.
    pub const KNOWN: [Method; 9] = [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Head,
        Method::Options,
        Method::WebSocket,
        Method::Grpc,
    ];

    /// The method for a wire name: a known name gets its variant, anything
    /// else is `Custom`. Names are case-sensitive, as on the wire.
    pub fn from_name(name: &str) -> Method {
        Method::KNOWN
            .into_iter()
            .find(|m| m.as_str() == name)
            .unwrap_or_else(|| Method::Custom(name.to_string()))
    }

    /// The wire form of the method, e.g. `GET`; `WS` for a WebSocket and
    /// `GRPC` for a gRPC call.
    pub fn as_str(&self) -> &str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
            Method::Head => "HEAD",
            Method::Options => "OPTIONS",
            Method::WebSocket => "WS",
            Method::Grpc => "GRPC",
            Method::Custom(s) => s,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyValue {
    pub name: String,
    pub value: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Body {
    #[default]
    None,
    Json(String),
    Text(String),
    Xml(String),
    /// Boxed: it would make every request larger otherwise.
    GraphQl(Box<GraphQl>),
    FormUrlEncoded(Vec<KeyValue>),
    Multipart(Vec<Part>),
    File(PathBuf),
}

/// A GraphQL operation, sent as JSON. Every field may hold `{{var}}`s.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct GraphQl {
    pub query: String,
    /// The text of a JSON object, or blank. Text rather than parsed JSON, so
    /// an unquoted `{{var}}` can stand for a number.
    pub variables: String,
    /// Which operation of `query` to run, sent as `operationName`; blank
    /// sends none.
    pub operation: String,
    /// What a subscription sends to open its connection, often the
    /// credentials: the text of a JSON object, or blank for nothing.
    pub connection: String,
}

/// The gRPC method to call and where its description comes from. Every field
/// may hold `{{var}}`s.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Grpc {
    /// `package.Service/Method`.
    pub method: String,
    /// The `.proto` files that describe it, relative to the collection. With
    /// none, the server is asked (server reflection).
    pub protos: Vec<String>,
    /// Folders to look for the files' imports in, relative to the collection.
    pub import_paths: Vec<String>,
}

/// A saved WebSocket or gRPC message. `content` may hold `{{var}}`s. A gRPC
/// one is JSON, whatever its kind.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Message {
    /// What the message list shows; blank shows its number.
    pub name: String,
    pub kind: MessageKind,
    pub content: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum MessageKind {
    #[default]
    Text,
    /// Sent as a text frame, exactly as written.
    Json,
    /// Base64, sent as a binary frame.
    Binary,
}

impl MessageKind {
    /// What the file stores.
    pub fn id(self) -> &'static str {
        match self {
            MessageKind::Text => "text",
            MessageKind::Json => "json",
            MessageKind::Binary => "binary",
        }
    }

    pub fn from_id(id: &str) -> Option<MessageKind> {
        [MessageKind::Text, MessageKind::Json, MessageKind::Binary]
            .into_iter()
            .find(|k| k.id() == id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub name: String,
    pub value: PartValue,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PartValue {
    Text(String),
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Auth {
    #[default]
    Inherit,
    None,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        location: ApiKeyLocation,
    },
    /// OAuth 2.0: a token is fetched from `token_url` before the request is
    /// sent and sent as `Bearer`.
    OAuth2(OAuth2),
    /// HTTP Digest: answers the server's challenge.
    Digest {
        username: String,
        password: String,
    },
    /// AWS Signature Version 4, in headers.
    AwsSigV4(AwsSigV4),
}

/// AWS Signature Version 4 settings. Every field may hold `{{var}}`s.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AwsSigV4 {
    pub access_key: String,
    pub secret_key: String,
    /// Of temporary credentials; empty for none.
    pub session_token: String,
    pub region: String,
    pub service: String,
}

impl AwsSigV4 {
    /// Every user-entered string, in the order of the fields.
    pub fn texts(&self) -> [&String; 5] {
        [
            &self.access_key,
            &self.secret_key,
            &self.session_token,
            &self.region,
            &self.service,
        ]
    }

    /// Mutable twin of [`AwsSigV4::texts`], same order.
    pub fn texts_mut(&mut self) -> [&mut String; 5] {
        [
            &mut self.access_key,
            &mut self.secret_key,
            &mut self.session_token,
            &mut self.region,
            &mut self.service,
        ]
    }
}

/// OAuth 2.0 settings. Every field may hold `{{var}}`s.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct OAuth2 {
    pub grant: OAuth2Grant,
    pub token_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// Space-separated scopes; empty sends no `scope`.
    pub scope: String,
    pub client_auth: ClientAuth,
}

/// The OAuth 2.0 grant, with the fields only that grant uses.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum OAuth2Grant {
    #[default]
    ClientCredentials,
    AuthorizationCode {
        auth_url: String,
        redirect_uri: String,
        pkce: bool,
    },
    Password {
        username: String,
        password: String,
    },
}

impl OAuth2Grant {
    /// The grant's name in the file format.
    pub fn id(&self) -> &'static str {
        match self {
            OAuth2Grant::ClientCredentials => "client_credentials",
            OAuth2Grant::AuthorizationCode { .. } => "authorization_code",
            OAuth2Grant::Password { .. } => "password",
        }
    }
}

impl OAuth2 {
    /// Every user-entered string, in a fixed order (shared fields, then the
    /// grant's).
    pub fn texts(&self) -> Vec<&String> {
        let mut v = vec![
            &self.token_url,
            &self.client_id,
            &self.client_secret,
            &self.scope,
        ];
        match &self.grant {
            OAuth2Grant::ClientCredentials => {}
            OAuth2Grant::AuthorizationCode {
                auth_url,
                redirect_uri,
                ..
            } => v.extend([auth_url, redirect_uri]),
            OAuth2Grant::Password { username, password } => v.extend([username, password]),
        }
        v
    }

    /// Mutable twin of [`OAuth2::texts`], same order.
    pub fn texts_mut(&mut self) -> Vec<&mut String> {
        let mut v = vec![
            &mut self.token_url,
            &mut self.client_id,
            &mut self.client_secret,
            &mut self.scope,
        ];
        match &mut self.grant {
            OAuth2Grant::ClientCredentials => {}
            OAuth2Grant::AuthorizationCode {
                auth_url,
                redirect_uri,
                ..
            } => v.extend([auth_url, redirect_uri]),
            OAuth2Grant::Password { username, password } => v.extend([username, password]),
        }
        v
    }

    /// The secret-bearing strings: `client_secret`, and `password` for the
    /// password grant.
    pub fn secret_texts(&self) -> Vec<&String> {
        let mut v = vec![&self.client_secret];
        if let OAuth2Grant::Password { password, .. } = &self.grant {
            v.push(password);
        }
        v
    }
}

/// Where the client ID and secret go in the token request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ClientAuth {
    /// An `Authorization: Basic` header (RFC 6749 §2.3.1, the default).
    #[default]
    Basic,
    /// `client_id` and `client_secret` form fields.
    Body,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApiKeyLocation {
    Header,
    Query,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum AssertOp {
    Eq,
    Neq,
    Gt,
    Lt,
    Contains,
    Matches,
    Exists,
    IsType,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Assert {
    pub expr: String,
    pub op: AssertOp,
    pub value: Option<serde_json::Value>,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Capture {
    pub var: String,
    pub from: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Scripts {
    pub pre: String,
    pub post: String,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct RequestSettings {
    pub timeout_ms: Option<u64>,
    pub follow_redirects: Option<bool>,
    pub skip_tls_verify: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub openapi: String,
    pub operation: String,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Request {
    pub name: String,
    pub method: Method,
    pub url: String,
    pub params: Vec<KeyValue>,
    pub path_params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    pub body: Body,
    /// Only used with [`Method::Grpc`].
    pub grpc: Grpc,
    /// Messages to send over a WebSocket or in a gRPC call. Only used with
    /// [`Method::WebSocket`] and [`Method::Grpc`]. A gRPC method that takes
    /// one message gets the first.
    pub messages: Vec<Message>,
    pub asserts: Vec<Assert>,
    pub captures: Vec<Capture>,
    pub scripts: Scripts,
    pub settings: RequestSettings,
    pub source: Option<Source>,
}
