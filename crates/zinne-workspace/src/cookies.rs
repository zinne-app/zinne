//! What the cookie editor needs besides the jar: expiry times as text, and
//! the host a new cookie is most likely for.

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone as _};
use zinne_core::vars::VarContext;
use zinne_http::cookie_domain;

use crate::workspace::{TabId, Workspace};

/// What stands for no expiry time.
pub const SESSION: &str = "Session";

/// An expiry time, in seconds since the Unix epoch, as local time.
pub fn expires_text(expires: Option<i64>) -> String {
    let at = expires.and_then(|at| Local.timestamp_opt(at, 0).single());
    let Some(at) = at else {
        return SESSION.into();
    };
    let format = match at.timestamp() % 60 {
        0 => "%Y-%m-%d %H:%M",
        _ => "%Y-%m-%d %H:%M:%S",
    };
    at.format(format).to_string()
}

/// The expiry time in `text`: a date, which lasts to its end, or a date and
/// time, both local; or what HTTP and JSON use, which name their zone. Blank
/// is `Ok(None)`.
#[allow(clippy::result_unit_err)]
pub fn parse_expires(text: &str) -> Result<Option<i64>, ()> {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case(SESSION) {
        return Ok(None);
    }
    let zoned = DateTime::parse_from_rfc3339(text).or_else(|_| DateTime::parse_from_rfc2822(text));
    if let Ok(at) = zoned {
        return Ok(Some(at.timestamp()));
    }
    let end = NaiveTime::from_hms_opt(23, 59, 59).unwrap_or_default();
    let local = [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
    .or_else(|| {
        let day = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
        Some(day.and_time(end))
    })
    .ok_or(())?;
    let at = Local.from_local_datetime(&local).earliest().ok_or(())?;
    Ok(Some(at.timestamp()))
}

impl Workspace {
    /// The host the tab's draft goes to, in the active environment. `None`
    /// when its URL has none, or it can't be told.
    pub fn request_host(&self, tab: TabId) -> Option<String> {
        let t = self.tab(tab)?;
        let open = self.collection(t.collection)?;
        let vars = VarContext::new(&open.collection, open.active_env.as_deref(), &open.runtime);
        let url = vars.interpolate(&t.draft.url);
        if !url.unresolved.is_empty() {
            return None;
        }
        cookie_domain(&url.text).map(|(host, _)| host)
    }
}

#[cfg(test)]
mod tests {
    use super::{expires_text, parse_expires};

    #[test]
    fn times_go_both_ways() {
        for text in ["2030-01-31 18:05", "2030-07-01 00:00:09", "Session"] {
            let at = parse_expires(text).unwrap();
            assert_eq!(expires_text(at), text);
        }
        let end = parse_expires("2030-01-31").unwrap();
        assert_eq!(expires_text(end), "2030-01-31 23:59:59");
        assert_eq!(
            parse_expires("2030-01-31T18:05"),
            parse_expires("2030-01-31 18:05")
        );
        assert_eq!(parse_expires("  "), Ok(None));
    }

    #[test]
    fn times_with_a_zone() {
        let at = Ok(Some(1_792_567_680));
        assert_eq!(parse_expires("Wed, 21 Oct 2026 07:28:00 GMT"), at);
        assert_eq!(parse_expires("2026-10-21T07:28:00Z"), at);
        assert_eq!(parse_expires("2026-10-21T09:28:00+02:00"), at);
    }

    #[test]
    fn not_times() {
        for text in ["tomorrow", "2030-02-30", "2030-01-31 25:00", "12/31/2030"] {
            assert_eq!(parse_expires(text), Err(()), "{text}");
        }
    }
}
