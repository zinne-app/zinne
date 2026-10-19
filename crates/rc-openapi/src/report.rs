/// What an import/sync report item is about. Some kinds are produced by
/// spec loading, the others by request generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReportKind {
    RemoteRef,
    BrokenRef,
    OAuth2,
    OpenIdConnect,
    ApiKeyInCookie,
    CookieParam,
    Callbacks,
    Webhooks,
    NoSample,
    ExternalExample,
    NoServers,
    RelativeServer,
}

/// Something in the spec that was skipped or approximated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportItem {
    pub kind: ReportKind,
    /// operation key, if tied to one
    pub operation: Option<String>,
    pub message: String,
}
