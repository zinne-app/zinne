//! The loopback redirect listener (RFC 8252 §7.3): a one-shot HTTP server
//! on 127.0.0.1, localhost or [::1] that waits for the authorization
//! server's redirect and answers the browser with a small page.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

/// How long a browser sign-in may take.
pub(crate) const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

/// A listener bound and accepting on the redirect URI's host and port.
pub(crate) struct Listener {
    /// The redirect URI with the real port: what the authorization and token
    /// requests send.
    pub redirect_uri: String,
    /// The redirect URI's path: the only one answered with more than a 404.
    path: String,
    listener: TcpListener,
}

/// Why no code came back.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WaitError {
    TimedOut,
    Cancelled,
    /// The redirect carried `error` (RFC 6749 §4.1.2.1).
    Denied {
        error: String,
        description: Option<String>,
    },
    WrongState,
    NoCode,
}

impl fmt::Display for WaitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WaitError::TimedOut => write!(f, "OAuth 2.0 sign-in timed out after 5 minutes"),
            WaitError::Cancelled => write!(f, "cancelled"),
            WaitError::Denied { error, description } => {
                write!(f, "OAuth 2.0 authorization failed: {error}")?;
                if let Some(d) = description {
                    write!(f, " ({d})")?;
                }
                Ok(())
            }
            WaitError::WrongState => {
                write!(f, "OAuth 2.0 authorization answered with the wrong state")
            }
            WaitError::NoCode => write!(f, "OAuth 2.0 redirect has no code"),
        }
    }
}

impl Listener {
    /// Binds the host and port of `uri`, which must be `http://` on
    /// 127.0.0.1, localhost or [::1] with an explicit port; port 0 picks a
    /// free one. Accepting starts at once, so the browser can't arrive first.
    pub(crate) fn bind(uri: &str) -> Result<Listener, String> {
        let refused = || {
            format!(
                "OAuth 2.0 redirect URI must be http://127.0.0.1, localhost or [::1] with a \
                 port: {uri}"
            )
        };
        let url = url::Url::parse(uri).map_err(|_| refused())?;
        if url.scheme() != "http" || !has_explicit_port(uri) {
            return Err(refused());
        }
        let ip = match url.host() {
            Some(url::Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST => IpAddr::V4(ip),
            Some(url::Host::Ipv6(ip)) if ip == Ipv6Addr::LOCALHOST => IpAddr::V6(ip),
            Some(url::Host::Domain(d)) if d.eq_ignore_ascii_case("localhost") => {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            }
            _ => return Err(refused()),
        };
        let port = url.port_or_known_default().ok_or_else(refused)?;
        let std = std::net::TcpListener::bind(SocketAddr::new(ip, port)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                format!("OAuth 2.0 redirect port {port} is in use")
            } else {
                format!("OAuth 2.0 couldn't listen on {ip} port {port}: {e}")
            }
        })?;
        let listen = |e: std::io::Error| format!("OAuth 2.0 couldn't listen on {ip}: {e}");
        std.set_nonblocking(true).map_err(listen)?;
        let actual = std.local_addr().map_err(listen)?.port();
        let listener = TcpListener::from_std(std).map_err(listen)?;
        let redirect_uri = if port == 0 {
            let mut url = url.clone();
            let _ = url.set_port(Some(actual));
            url.to_string()
        } else {
            // Exactly as typed: providers compare it with the registered one.
            uri.to_string()
        };
        Ok(Listener {
            redirect_uri,
            path: url.path().to_string(),
            listener,
        })
    }

    /// Waits for the redirect to this listener's path and answers it with a
    /// page; other paths get a 404 and the wait goes on. Returns the code
    /// when `state` matches.
    pub(crate) async fn wait(
        self,
        state: &str,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<String, WaitError> {
        let deadline = tokio::time::Instant::now() + timeout;
        let (tx, mut rx) = mpsc::channel::<(TcpStream, String)>(8);
        // Each connection reads its request on its own, so an idle one (a
        // browser's speculative connection) holds nothing up. Dropping the
        // set when the wait ends closes the rest.
        let mut readers = JoinSet::new();
        loop {
            tokio::select! {
                () = cancel.cancelled() => return Err(WaitError::Cancelled),
                () = tokio::time::sleep_until(deadline) => return Err(WaitError::TimedOut),
                accepted = self.listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { continue };
                    let tx = tx.clone();
                    readers.spawn(async move {
                        if let Some(target) = read_target(&mut stream).await {
                            let _ = tx.send((stream, target)).await;
                        }
                    });
                }
                Some((mut stream, target)) = rx.recv() => {
                    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                    if path != self.path {
                        respond(&mut stream, "404 Not Found", "<h1>Not found</h1>").await;
                        continue;
                    }
                    let result = redirect_result(query, state);
                    let page = match &result {
                        Ok(_) => SIGNED_IN.to_string(),
                        Err(e) => failed_page(e),
                    };
                    respond(&mut stream, "200 OK", &page).await;
                    return result;
                }
            }
        }
    }
}

const SIGNED_IN: &str = "<h1>Signed in</h1><p>You can close this tab and go back to Zinne.</p>";

/// The largest request head read from the browser.
const MAX_HEAD: usize = 16 * 1024;

/// `http://host:port...` names its port (`url` drops a default `:80`).
fn has_explicit_port(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // After an IPv6 literal's `]`, or anywhere in other hosts.
    let after_host = authority.rsplit_once(']').map_or(authority, |(_, p)| p);
    after_host
        .split_once(':')
        .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The redirect's code, or why there is none.
fn redirect_result(query: &str, state: &str) -> Result<String, WaitError> {
    let mut code = None;
    let mut got_state = None;
    let mut error = None;
    let mut description = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        let v = Some(v.into_owned());
        match &*k {
            "code" => code = v,
            "state" => got_state = v,
            "error" => error = v,
            "error_description" => description = v,
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(WaitError::Denied { error, description });
    }
    if got_state.as_deref() != Some(state) {
        return Err(WaitError::WrongState);
    }
    code.filter(|c| !c.is_empty()).ok_or(WaitError::NoCode)
}

fn failed_page(e: &WaitError) -> String {
    let text = match e {
        WaitError::Denied { error, description } => match description {
            Some(d) => format!("{error}: {d}"),
            None => error.clone(),
        },
        other => other.to_string(),
    };
    format!("<h1>Sign-in failed</h1><p>{}</p>", html_escape(&text))
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Reads a request head and returns its target (`/path?query`), or `None`
/// when the connection closes or sends too much first.
async fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).await.ok()?;
        if n == 0 || head.len() + n > MAX_HEAD {
            return None;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let line = head.split(|&b| b == b'\r').next()?;
    let line = std::str::from_utf8(line).ok()?;
    let mut parts = line.split(' ');
    let _method = parts.next()?;
    parts.next().map(str::to_string)
}

/// Answers with `body` as HTML and closes the connection.
async fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let write = async {
        stream.write_all(response.as_bytes()).await?;
        stream.shutdown().await
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), write).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    const URI: &str = "http://127.0.0.1:0/callback";

    /// GETs `path` from the listener at `redirect_uri`, returning the raw
    /// response.
    async fn get(redirect_uri: &str, path: &str) -> String {
        let authority = redirect_uri
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .to_string();
        let mut s = TcpStream::connect(&authority).await.unwrap();
        let req = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    /// Waits on a fresh listener while `paths` are fetched in order, returning
    /// the wait's result and each response.
    async fn wait_for(state: &str, paths: &[&str]) -> (Result<String, WaitError>, Vec<String>) {
        let l = Listener::bind(URI).unwrap();
        let uri = l.redirect_uri.clone();
        let cancel = CancellationToken::new();
        let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
        let client = tokio::spawn(async move {
            let mut out = Vec::new();
            for p in paths {
                out.push(get(&uri, &p).await);
            }
            out
        });
        let r = l.wait(state, Duration::from_secs(10), &cancel).await;
        (r, client.await.unwrap())
    }

    #[test]
    fn rejects_non_loopback() {
        for uri in [
            "https://example.com/cb",
            "http://127.0.0.1/cb",
            "http://10.0.0.1:80/cb",
            "http://example.com:8080/cb",
        ] {
            let err = Listener::bind(uri).err().unwrap();
            assert_eq!(
                err,
                format!(
                    "OAuth 2.0 redirect URI must be http://127.0.0.1, localhost or [::1] \
                     with a port: {uri}"
                )
            );
        }
    }

    #[tokio::test]
    async fn port_zero_picks_a_port() {
        let l = Listener::bind(URI).unwrap();
        assert!(!l.redirect_uri.contains(":0/"), "{}", l.redirect_uri);
        assert!(l.redirect_uri.starts_with("http://127.0.0.1:"));
        assert!(l.redirect_uri.ends_with("/callback"));
    }

    #[tokio::test]
    async fn fixed_port_keeps_the_uri() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        drop(taken);
        let uri = format!("http://localhost:{port}/cb");
        let l = Listener::bind(&uri).unwrap();
        assert_eq!(l.redirect_uri, uri);
    }

    #[tokio::test]
    async fn port_in_use() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let err = Listener::bind(&format!("http://127.0.0.1:{port}/callback"))
            .err()
            .unwrap();
        assert_eq!(err, format!("OAuth 2.0 redirect port {port} is in use"));
    }

    #[tokio::test]
    async fn other_paths_get_404() {
        let (r, pages) = wait_for("s", &["/favicon.ico", "/callback?code=c&state=s"]).await;
        assert_eq!(r, Ok("c".to_string()));
        assert!(pages[0].starts_with("HTTP/1.1 404"), "{}", pages[0]);
        assert!(pages[1].starts_with("HTTP/1.1 200"), "{}", pages[1]);
        assert!(pages[1].contains("text/html; charset=utf-8"));
        assert!(pages[1].contains("<h1>Signed in</h1>"), "{}", pages[1]);
    }

    #[tokio::test]
    async fn state_is_percent_decoded() {
        let (r, _) = wait_for("a-b_c", &["/callback?code=c%2D1&state=a%2Db%5Fc"]).await;
        assert_eq!(r, Ok("c-1".to_string()));
    }

    #[tokio::test]
    async fn wrong_state() {
        let (r, pages) = wait_for("s", &["/callback?code=c&state=other"]).await;
        assert_eq!(r, Err(WaitError::WrongState));
        assert!(pages[0].contains("<h1>Sign-in failed</h1>"), "{}", pages[0]);
    }

    #[tokio::test]
    async fn no_code() {
        let (r, _) = wait_for("s", &["/callback?state=s"]).await;
        assert_eq!(r, Err(WaitError::NoCode));
        assert_eq!(r.unwrap_err().to_string(), "OAuth 2.0 redirect has no code");
    }

    #[tokio::test]
    async fn error_redirect() {
        let (r, pages) = wait_for(
            "s",
            &["/callback?error=access_denied&error_description=User+%3Cdenied%3E&state=s"],
        )
        .await;
        let e = r.unwrap_err();
        assert_eq!(
            e.to_string(),
            "OAuth 2.0 authorization failed: access_denied (User <denied>)"
        );
        assert!(
            pages[0].contains("<h1>Sign-in failed</h1><p>access_denied: User &lt;denied&gt;</p>"),
            "{}",
            pages[0]
        );
    }

    #[tokio::test]
    async fn timeout() {
        let l = Listener::bind(URI).unwrap();
        let r = l
            .wait("s", Duration::from_millis(50), &CancellationToken::new())
            .await;
        assert_eq!(r, Err(WaitError::TimedOut));
        assert_eq!(
            WaitError::TimedOut.to_string(),
            "OAuth 2.0 sign-in timed out after 5 minutes"
        );
    }

    #[tokio::test]
    async fn cancel() {
        let l = Listener::bind(URI).unwrap();
        let cancel = CancellationToken::new();
        let c = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            c.cancel();
        });
        let r = l.wait("s", Duration::from_secs(10), &cancel).await;
        assert_eq!(r, Err(WaitError::Cancelled));
    }

    #[tokio::test]
    async fn idle_connection_does_not_block_the_callback() {
        let l = Listener::bind(URI).unwrap();
        let uri = l.redirect_uri.clone();
        let authority = uri[7..].split('/').next().unwrap().to_string();
        // A browser's speculative connection that never sends anything.
        let _idle = TcpStream::connect(&authority).await.unwrap();
        let client = tokio::spawn(async move { get(&uri, "/callback?code=c&state=s").await });
        let r = l
            .wait("s", Duration::from_secs(10), &CancellationToken::new())
            .await;
        assert_eq!(r, Ok("c".to_string()));
        client.await.unwrap();
    }
}
