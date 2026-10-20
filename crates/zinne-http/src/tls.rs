//! TLS and proxy configuration applied to each client builder.

use std::path::Path;

use reqwest::{Certificate, ClientBuilder, Identity, NoProxy, Proxy};

use crate::{HttpError, HttpSettings, ProxySetting};

/// Apply the custom CA, the client certificate and, when asked, skip-verify.
///
/// `ca_file` goes through `tls_certs_merge`, which keeps the built-in or
/// platform roots and adds the file's certificates on top of them.
pub(crate) fn apply_tls(
    mut builder: ClientBuilder,
    settings: &HttpSettings,
    skip_tls_verify: bool,
) -> Result<ClientBuilder, HttpError> {
    if let Some(path) = &settings.ca_file {
        let pem = read(path)?;
        let certs = Certificate::from_pem_bundle(&pem)
            .map_err(|e| HttpError::Tls(format!("CA file {}: {e}", path.display())))?;
        if certs.is_empty() {
            return Err(HttpError::Tls(format!(
                "CA file {}: no certificates found",
                path.display()
            )));
        }
        builder = builder.tls_certs_merge(certs);
    }
    if let Some(path) = &settings.client_cert_pem {
        let pem = read(path)?;
        let identity = Identity::from_pem(&pem)
            .map_err(|e| HttpError::Tls(format!("client certificate {}: {e}", path.display())))?;
        builder = builder.identity(identity);
    }
    if skip_tls_verify {
        builder = builder.tls_danger_accept_invalid_certs(true);
    }
    Ok(builder)
}

/// `System` keeps reqwest's default (`HTTP(S)_PROXY`/`NO_PROXY`), `Manual`
/// routes everything through the given proxy except `NO_PROXY` hosts, and
/// `Off` disables proxies.
pub(crate) fn apply_proxy(
    builder: ClientBuilder,
    proxy: &ProxySetting,
) -> Result<ClientBuilder, HttpError> {
    Ok(match proxy {
        ProxySetting::System => builder,
        ProxySetting::Off => builder.no_proxy(),
        ProxySetting::Manual(url) => {
            let proxy = Proxy::all(url)
                .map_err(|e| HttpError::InvalidRequest(format!("proxy {url:?}: {e}")))?
                .no_proxy(NoProxy::from_env());
            builder.proxy(proxy)
        }
    })
}

fn read(path: &Path) -> Result<Vec<u8>, HttpError> {
    std::fs::read(path).map_err(|e| HttpError::Io(format!("{}: {e}", path.display())))
}
