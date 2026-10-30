//! Saved sends: the sidebar panel that lists them and the read-only tab that
//! shows one.

pub mod entry;
pub mod panel;

/// What a history row shows of a sent URL: the path and query, without the
/// scheme and host, e.g. `/users/42?x=1`. A URL with no path shows `/`; text
/// that isn't a URL is shown as it is.
pub fn display_path(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let tail = &rest[rest.find(['/', '?', '#']).unwrap_or(rest.len())..];
    if tail.starts_with('/') {
        tail.to_string()
    } else {
        format!("/{tail}")
    }
}
