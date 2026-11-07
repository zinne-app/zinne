//! Serves a phase's `pm.sendRequest` calls through the collection's engine:
//! the script thread hands each call to the async side over a channel and
//! blocks until it is answered.

use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use zinne_http::{
    HttpEngine, HttpError, HttpSettings, PreparedBody, PreparedPart, PreparedPartKind,
    PreparedRequest,
};
use zinne_script::{
    PhaseInput, PhaseOutput, ScriptBody, ScriptFailure, ScriptHttpError, ScriptHttpRequest,
    ScriptHttpResponse,
};

use crate::run::run_blocking;

type Reply = oneshot::Sender<Result<ScriptHttpResponse, ScriptHttpError>>;

/// A script call as the engine sends it: the engine's default timeout,
/// redirects followed, and the collection's skip-TLS-verify setting. The
/// script side has already set any `Content-Type`.
pub(crate) fn prepared(req: ScriptHttpRequest, defaults: &HttpSettings) -> PreparedRequest {
    let body = match req.body {
        ScriptBody::None => PreparedBody::None,
        ScriptBody::Text(t) => PreparedBody::Bytes(t.into_bytes()),
        ScriptBody::Form(fields) => {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (n, v) in &fields {
                ser.append_pair(n, v);
            }
            PreparedBody::Bytes(ser.finish().into_bytes())
        }
        ScriptBody::Multipart(parts) => PreparedBody::Multipart(
            parts
                .into_iter()
                .map(|(name, text)| PreparedPart {
                    name,
                    kind: PreparedPartKind::Text(text),
                })
                .collect(),
        ),
    };
    PreparedRequest {
        method: req.method,
        url: req.url,
        headers: req.headers,
        body,
        timeout: None,
        follow_redirects: true,
        skip_tls_verify: defaults.skip_tls_verify,
    }
}

/// Runs a phase (see `run_blocking`) and sends its script calls with
/// `engine` while it runs. Returns as soon as the phase is done.
pub(crate) async fn run_phase_serving(
    mut input: PhaseInput,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: &CancellationToken,
) -> Result<PhaseOutput, ScriptFailure> {
    let (tx, mut rx) = mpsc::channel::<(ScriptHttpRequest, Reply)>(1);
    // Runs on the phase's blocking thread. A closed channel means the
    // serving side is gone, which only happens when the run is dropped.
    input.sender = Some(Arc::new(move |req| {
        let (reply, answer) = oneshot::channel();
        tx.blocking_send((req, reply))
            .map_err(|_| ScriptHttpError::Cancelled)?;
        answer
            .blocking_recv()
            .unwrap_or(Err(ScriptHttpError::Cancelled))
    }));
    let phase = run_blocking(input);
    tokio::pin!(phase);
    loop {
        tokio::select! {
            out = &mut phase => return out,
            Some((req, reply)) = rx.recv() => {
                let answer = engine
                    .send(prepared(req, defaults), cancel.clone())
                    .await
                    .map(|r| ScriptHttpResponse {
                        status: r.status,
                        reason: r.reason,
                        headers: r.headers,
                        body: r.body,
                        elapsed: r.elapsed,
                    })
                    .map_err(|e| match e {
                        HttpError::Cancelled => ScriptHttpError::Cancelled,
                        e => ScriptHttpError::Failed(e.to_string()),
                    });
                // Dropped only if the phase thread panicked.
                let _ = reply.send(answer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(body: ScriptBody) -> ScriptHttpRequest {
        ScriptHttpRequest {
            method: "POST".into(),
            url: "http://h/x".into(),
            headers: vec![("A".into(), "1".into())],
            body,
        }
    }

    #[test]
    fn prepared_uses_defaults_and_adds_no_headers() {
        let defaults = HttpSettings {
            skip_tls_verify: true,
            ..HttpSettings::default()
        };
        let p = prepared(req(ScriptBody::None), &defaults);
        assert_eq!(p.method, "POST");
        assert_eq!(p.url, "http://h/x");
        assert_eq!(p.headers, [("A".to_owned(), "1".to_owned())]);
        assert_eq!(p.body, PreparedBody::None);
        assert_eq!(p.timeout, None);
        assert!(p.follow_redirects);
        assert!(p.skip_tls_verify);
    }

    #[test]
    fn prepared_bodies() {
        let d = HttpSettings::default();
        let text = prepared(req(ScriptBody::Text("hi".into())), &d);
        assert_eq!(text.body, PreparedBody::Bytes(b"hi".to_vec()));

        let form = ScriptBody::Form(vec![("a b".into(), "c&d".into()), ("e".into(), "".into())]);
        let form = prepared(req(form), &d);
        assert_eq!(form.body, PreparedBody::Bytes(b"a+b=c%26d&e=".to_vec()));

        let parts = ScriptBody::Multipart(vec![("f".into(), "v".into())]);
        let parts = prepared(req(parts), &d);
        assert_eq!(
            parts.body,
            PreparedBody::Multipart(vec![PreparedPart {
                name: "f".into(),
                kind: PreparedPartKind::Text("v".into()),
            }])
        );
        assert_eq!(parts.headers.len(), 1);
    }
}
