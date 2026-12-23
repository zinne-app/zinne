//! The cookie jar as something to look at and edit.

use cookie_store::{CookieDomain, CookieExpiration, CookieStore, RawCookie};
use reqwest::Url;
use time::OffsetDateTime;

use crate::HttpEngine;

/// One cookie held in the engine's jar. Its domain, path and name together
/// are what tells it from the others.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookieInfo {
    pub name: String,
    pub value: String,
    /// A host, lower case and without a leading dot.
    pub domain: String,
    /// Sent to the hosts below `domain` too.
    pub subdomains: bool,
    pub path: String,
    /// In seconds since the Unix epoch; `None` for a session cookie.
    pub expires: Option<i64>,
    /// Sent over HTTPS only, and to this computer.
    pub secure: bool,
    /// Out of reach of a page's scripts; it changes nothing here.
    pub http_only: bool,
}

/// Why a cookie can't go in the jar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CookieError {
    #[error("A cookie needs a name")]
    NoName,
    #[error("The name can't contain =, ; or line breaks")]
    Name,
    #[error("The value can't contain ; or line breaks")]
    Value,
    #[error("The domain must be a host, like example.com")]
    Domain,
    #[error("The path must start with / and can't contain ;")]
    Path,
    #[error("The expiry time has passed")]
    Expired,
    #[error("There is already a cookie with this name, domain and path")]
    Exists,
}

impl CookieInfo {
    fn is_same(&self, other: &CookieInfo) -> bool {
        (&self.domain, &self.path, &self.name) == (&other.domain, &other.path, &other.name)
    }
}

/// The host in what someone typed for a domain, which may be a whole URL, and
/// whether it began with a dot, which means the hosts below it too. `None`
/// when there is no host in it.
pub fn cookie_domain(text: &str) -> Option<(String, bool)> {
    let text = text.trim();
    let text = text.split_once("://").map_or(text, |(_, rest)| rest);
    let bare = text.strip_prefix('*').unwrap_or(text);
    let (host, below) = match bare.strip_prefix('.') {
        Some(host) => (host, true),
        None => (text, false),
    };
    let url = Url::parse(&format!("https://{host}")).ok()?;
    let host = url.host_str()?;
    let is_ip = host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok();
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if !is_ip && !host.chars().all(plain) {
        return None;
    }
    // An address has no hosts below it.
    Some((host.to_owned(), below && !is_ip))
}

/// `cookie` tidied up, or what is wrong with it.
fn checked(cookie: &CookieInfo) -> Result<CookieInfo, CookieError> {
    let bad = |text: &str, also: &[char]| {
        text.chars()
            .any(|c| c == ';' || c.is_control() || also.contains(&c))
    };
    let name = cookie.name.trim();
    if name.is_empty() {
        return Err(CookieError::NoName);
    }
    if bad(name, &['=']) {
        return Err(CookieError::Name);
    }
    let value = cookie.value.trim();
    if bad(value, &[]) {
        return Err(CookieError::Value);
    }
    let (domain, below) = cookie_domain(&cookie.domain).ok_or(CookieError::Domain)?;
    let is_ip = domain.starts_with('[') || domain.parse::<std::net::Ipv4Addr>().is_ok();
    let path = match cookie.path.trim() {
        "" => "/",
        path => path,
    };
    if !path.starts_with('/') || bad(path, &[]) {
        return Err(CookieError::Path);
    }
    let now = OffsetDateTime::now_utc().unix_timestamp();
    if cookie.expires.is_some_and(|at| at <= now) {
        return Err(CookieError::Expired);
    }
    Ok(CookieInfo {
        name: name.into(),
        value: value.into(),
        subdomains: !is_ip && (below || cookie.subdomains),
        domain,
        path: path.into(),
        ..cookie.clone()
    })
}

fn listed(store: &CookieStore) -> Vec<CookieInfo> {
    let mut all: Vec<CookieInfo> = store
        .iter_unexpired()
        .map(|c| CookieInfo {
            name: c.name().to_owned(),
            value: c.value().to_owned(),
            domain: c.domain.as_cow().unwrap_or_default().into_owned(),
            subdomains: matches!(c.domain, CookieDomain::Suffix(_)),
            path: String::from(&c.path),
            expires: match c.expires {
                CookieExpiration::AtUtc(at) => Some(at.unix_timestamp()),
                CookieExpiration::SessionEnd => None,
            },
            secure: c.secure() == Some(true),
            http_only: c.http_only() == Some(true),
        })
        .collect();
    all.sort_by(|a, b| (&a.domain, &a.path, &a.name).cmp(&(&b.domain, &b.path, &b.name)));
    all
}

impl HttpEngine {
    /// The cookies in the jar that haven't expired, by domain, path and name.
    pub fn cookies(&self) -> Vec<CookieInfo> {
        listed(&self.jar())
    }

    /// Put `cookie` in the jar, in place of `old` when it is a change to that
    /// one. Returns it as it is kept. A failure changes nothing.
    pub fn set_cookie(
        &self,
        cookie: &CookieInfo,
        old: Option<&CookieInfo>,
    ) -> Result<CookieInfo, CookieError> {
        let cookie = checked(cookie)?;
        let mut jar = self.jar();
        let moved = old.is_none_or(|old| !old.is_same(&cookie));
        if moved && listed(&jar).iter().any(|c| c.is_same(&cookie)) {
            return Err(CookieError::Exists);
        }
        let mut raw = RawCookie::new(cookie.name.clone(), cookie.value.clone());
        raw.set_path(cookie.path.clone());
        if cookie.subdomains {
            raw.set_domain(cookie.domain.clone());
        }
        if cookie.secure {
            raw.set_secure(true);
        }
        if cookie.http_only {
            raw.set_http_only(true);
        }
        if let Some(at) = cookie.expires {
            let at = OffsetDateTime::from_unix_timestamp(at).map_err(|_| CookieError::Expired)?;
            raw.set_expires(at);
        }
        // As if this host had set it.
        let url = Url::parse(&format!("https://{}/", cookie.domain));
        let url = url.map_err(|_| CookieError::Domain)?;
        jar.insert_raw(&raw, &url)
            .map_err(|_| CookieError::Domain)?;
        if let Some(old) = old.filter(|_| moved) {
            jar.remove(&old.domain, &old.path, &old.name);
        }
        Ok(cookie)
    }

    /// Take the cookie with the domain, path and name of `cookie` out.
    pub fn remove_cookie(&self, cookie: &CookieInfo) {
        self.jar()
            .remove(&cookie.domain, &cookie.path, &cookie.name);
    }

    /// Remove every cookie from the jar.
    pub fn clear_cookies(&self) {
        self.jar().clear();
    }
}
