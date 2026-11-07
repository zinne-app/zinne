//! `pm.sendRequest`, driven by a fake sender (no network).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use zinne_core::model::Request;
use zinne_script::{
    ConsoleLevel, ExchangeStatus, FailureKind, Iteration, Limits, Phase, PhaseInput, PhaseOutput,
    REDACTED, Script, ScriptBody, ScriptHttpError, ScriptHttpRequest, ScriptHttpResponse,
    ScriptReport, ScriptSender, VarTarget, Vars, run_phase,
};

type Recorded = Arc<Mutex<Vec<ScriptHttpRequest>>>;
type Reply = Result<ScriptHttpResponse, ScriptHttpError>;

fn ok_with(body: &[u8]) -> ScriptHttpResponse {
    ScriptHttpResponse {
        status: 200,
        reason: "OK".into(),
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: bytes::Bytes::copy_from_slice(body),
        elapsed: Duration::from_millis(12),
    }
}

fn ok() -> Reply {
    Ok(ok_with(
        br#"{"ok":true,"access_token":"tok","expires_in":3600}"#,
    ))
}

/// A sender that records each request and answers with `route(url)`.
fn fake(route: impl Fn(&str) -> Reply + Send + Sync + 'static) -> (ScriptSender, Recorded) {
    let calls: Recorded = Arc::default();
    let c = calls.clone();
    let sender: ScriptSender = Arc::new(move |req: ScriptHttpRequest| {
        let reply = route(&req.url);
        c.lock().unwrap().push(req);
        reply
    });
    (sender, calls)
}

fn script(origin: &str, code: &str) -> Script {
    Script {
        origin: origin.into(),
        code: code.into(),
    }
}

fn input(scripts: Vec<Script>, sender: Option<ScriptSender>) -> PhaseInput {
    PhaseInput {
        phase: Phase::Pre,
        scripts,
        request: Request::default(),
        response: None,
        vars: Vars::default(),
        limits: Limits::default(),
        cancelled: Arc::new(|| false),
        iteration: Iteration::default(),
        sender,
    }
}

/// One `request` script against the default fake.
fn run(code: &str) -> (PhaseOutput, Vec<ScriptHttpRequest>) {
    let (sender, calls) = fake(|_| ok());
    let out = run_phase(input(vec![script("request", code)], Some(sender)));
    let calls = calls.lock().unwrap().clone();
    (out, calls)
}

fn texts(out: &PhaseOutput) -> Vec<&str> {
    out.console.iter().map(|e| e.text.as_str()).collect()
}

fn warns(out: &PhaseOutput) -> Vec<&str> {
    out.console
        .iter()
        .filter(|e| e.level == ConsoleLevel::Warn)
        .map(|e| e.text.as_str())
        .collect()
}

fn pair(k: &str, v: &str) -> (String, String) {
    (k.into(), v.into())
}

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn no_failures(out: &PhaseOutput) {
    assert!(out.failures.is_empty(), "{:?}", out.failures);
}

#[test]
fn string_url_is_a_get() {
    let (out, calls) =
        run("pm.sendRequest('https://a/x', (e, r) => console.log(e, r.code, r.json().ok))");
    no_failures(&out);
    assert_eq!(
        calls,
        vec![ScriptHttpRequest {
            method: "GET".into(),
            url: "https://a/x".into(),
            headers: vec![],
            body: ScriptBody::None,
        }]
    );
    assert_eq!(texts(&out), ["null 200 true"]);
}

const REFERENCE: &str = r#"
const exp = Number(pm.environment.get("tokenExpiry") || 0);
if (!pm.environment.get("token") || Date.now() >= exp) {
  const basic = CryptoJS.enc.Base64.stringify(
    CryptoJS.enc.Utf8.parse(pm.environment.get("clientId") + ":" + pm.environment.get("clientSecret")));
  pm.sendRequest({
    url: pm.environment.get("authUrl"),
    method: "POST",
    header: [{ key: "Authorization", value: "Basic " + basic },
             { key: "Content-Type", value: "application/x-www-form-urlencoded" }],
    body: { mode: "urlencoded", urlencoded: [{ key: "grant_type", value: "client_credentials" }] },
  }, (err, res) => {
    if (err) { console.error(err); return; }
    const j = res.json();
    pm.environment.set("token", j.access_token);
    pm.environment.set("tokenExpiry", String(Date.now() + j.expires_in * 1000));
  });
}
"#;

#[test]
fn postman_object_is_normalised() {
    let (sender, calls) = fake(|_| ok());
    let mut inp = input(vec![script("collection", REFERENCE)], Some(sender));
    inp.vars = Vars {
        env_name: Some("dev".into()),
        environment: map(&[
            ("clientId", "id"),
            ("clientSecret", "secret"),
            ("authUrl", "https://auth/token"),
        ]),
        ..Vars::default()
    };
    let out = run_phase(inp);
    no_failures(&out);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.method, "POST");
    assert_eq!(call.url, "https://auth/token");
    assert!(
        call.headers
            .contains(&pair("Authorization", "Basic aWQ6c2VjcmV0"))
    );
    assert!(
        call.headers
            .contains(&pair("Content-Type", "application/x-www-form-urlencoded"))
    );
    assert_eq!(call.headers.len(), 2, "{:?}", call.headers);
    assert_eq!(
        call.body,
        ScriptBody::Form(vec![pair("grant_type", "client_credentials")])
    );
    let set = |name: &str| {
        out.ops
            .iter()
            .any(|o| o.target == VarTarget::Env && o.name == name && o.value.is_some())
    };
    assert!(set("token") && set("tokenExpiry"), "{:?}", out.ops);
    assert!(out.ops.iter().any(|o| o.value.as_deref() == Some("tok")));
}

#[test]
fn header_object_form_and_disabled_entries() {
    let (out, calls) = run(
        "pm.sendRequest({url: 'https://a/x', header: {A: '1'}}, () => {});
         pm.sendRequest({url: 'https://a/y', header: [{key: 'B', value: '2', disabled: true}, {key: 'C', value: 3}]}, () => {})",
    );
    no_failures(&out);
    assert_eq!(calls[0].headers, vec![pair("A", "1")]);
    assert_eq!(calls[1].headers, vec![pair("C", "3")]);
}

#[test]
fn auth_basic_and_bearer() {
    let (out, calls) = run(
        "pm.sendRequest({url: 'https://a/b', auth: {type: 'basic', basic: [{key: 'username', value: 'id'}, {key: 'password', value: 'secret'}]}}, () => {});
         pm.sendRequest({url: 'https://a/t', method: 'post', auth: {type: 'bearer', bearer: [{key: 'token', value: 't'}]}}, () => {});
         pm.sendRequest({url: 'https://a/n', auth: {type: 'noauth'}}, () => {});
         pm.sendRequest({url: 'https://a/o', auth: {type: 'oauth2'}}, (e, r) => console.log(e instanceof Error, e.message, r));",
    );
    no_failures(&out);
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[0].headers,
        vec![pair("Authorization", "Basic aWQ6c2VjcmV0")]
    );
    assert_eq!(calls[1].method, "POST");
    assert_eq!(calls[1].headers, vec![pair("Authorization", "Bearer t")]);
    assert_eq!(calls[2].headers, vec![]);
    assert_eq!(
        texts(&out),
        [
            r#"pm.sendRequest failed: auth type "oauth2" is not supported"#,
            r#"true auth type "oauth2" is not supported null"#,
        ]
    );
    assert_eq!(out.console[0].level, ConsoleLevel::Warn);
}

#[test]
fn raw_json_sets_content_type() {
    let (out, calls) = run(
        "pm.sendRequest({url: 'https://a/j', method: 'POST', body: {mode: 'raw', raw: '{}', options: {raw: {language: 'json'}}}}, () => {});
         pm.sendRequest({url: 'https://a/t', method: 'POST', body: {mode: 'raw', raw: '{}'}}, () => {});
         pm.sendRequest({url: 'https://a/k', method: 'POST', header: {'content-type': 'text/x'}, body: {mode: 'raw', raw: '{}', options: {raw: {language: 'json'}}}}, () => {});",
    );
    no_failures(&out);
    assert_eq!(
        calls[0].headers,
        vec![pair("Content-Type", "application/json")]
    );
    assert_eq!(calls[0].body, ScriptBody::Text("{}".into()));
    assert_eq!(calls[1].headers, vec![]);
    assert_eq!(calls[1].body, ScriptBody::Text("{}".into()));
    assert_eq!(calls[2].headers, vec![pair("content-type", "text/x")]);
}

#[test]
fn formdata_text_parts() {
    let (out, calls) = run(
        "pm.sendRequest({url: 'https://a/f', method: 'POST', body: {mode: 'formdata', formdata: [
            {key: 'a', value: '1', type: 'text'}, {key: 'b', value: '2'}, {key: 'c', value: '3', disabled: true}]}}, () => {});
         pm.sendRequest({url: 'https://a/g', method: 'POST', body: {mode: 'formdata', formdata: [
            {key: 'f', src: '/etc/passwd', type: 'file'}]}}, (e) => console.log(e.message));",
    );
    no_failures(&out);
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].body,
        ScriptBody::Multipart(vec![pair("a", "1"), pair("b", "2")])
    );
    assert!(texts(&out)[0].contains("file"), "{:?}", texts(&out));
}

#[test]
fn vars_are_substituted() {
    let (sender, calls) = fake(|_| ok());
    let mut inp = input(
        vec![script(
            "request",
            "pm.sendRequest('{{baseUrl}}/refresh', () => {});
             pm.variables.set('p', 'v');
             pm.sendRequest({url: '{{baseUrl}}/{{p}}', header: {'X-{{p}}': '{{p}}'},
               body: {mode: 'urlencoded', urlencoded: [{key: '{{p}}', value: '{{nope}}'}]}}, () => {});",
        )],
        Some(sender),
    );
    inp.vars.environment = map(&[("baseUrl", "https://a")]);
    inp.vars.env_name = Some("dev".into());
    let out = run_phase(inp);
    no_failures(&out);
    let calls = calls.lock().unwrap();
    assert_eq!(calls[0].url, "https://a/refresh");
    assert_eq!(calls[1].url, "https://a/v");
    assert_eq!(calls[1].headers[0], pair("X-v", "v"));
    assert_eq!(calls[1].body, ScriptBody::Form(vec![pair("v", "{{nope}}")]));
}

#[test]
fn queue_runs_after_the_script_and_before_the_next() {
    let (sender, _) = fake(|_| ok());
    let out = run_phase(input(
        vec![
            script(
                "collection",
                "pm.sendRequest('https://a/x', () => { console.log('cb'); pm.environment.set('t', 'v'); });
                 console.log('top');",
            ),
            script("request", "console.log(pm.environment.get('t'))"),
        ],
        Some(sender),
    ));
    no_failures(&out);
    assert_eq!(texts(&out), ["top", "cb", "v"]);
    assert_eq!(out.console[1].origin, "collection");
}

#[test]
fn nested_calls_run_in_order() {
    let (out, calls) = run(
        "pm.sendRequest('https://a/a', () => pm.sendRequest('https://a/b', () => console.log('b')));
         pm.sendRequest('https://a/c', () => console.log('c'));",
    );
    no_failures(&out);
    let urls: Vec<&str> = calls.iter().map(|c| c.url.as_str()).collect();
    assert_eq!(urls, ["https://a/a", "https://a/c", "https://a/b"]);
    assert_eq!(texts(&out), ["c", "b"]);
}

#[test]
fn callback_throw_is_a_script_failure() {
    let (sender, calls) = fake(|_| ok());
    let out = run_phase(input(
        vec![
            script(
                "collection",
                "pm.sendRequest('https://a/1', () => { throw new Error('boom'); });
                 pm.sendRequest('https://a/2', () => console.log('second'));",
            ),
            script("request", "console.log('next')"),
        ],
        Some(sender),
    ));
    assert_eq!(out.failures.len(), 1, "{:?}", out.failures);
    let f = &out.failures[0];
    assert_eq!(f.kind, FailureKind::Error);
    assert_eq!(f.origin, "collection");
    assert!(f.message.contains("boom"), "{}", f.message);
    assert_eq!(calls.lock().unwrap().len(), 2);
    assert_eq!(texts(&out), ["second", "next"]);
}

#[test]
fn queued_call_runs_after_a_throw() {
    let (out, calls) =
        run("pm.sendRequest('https://a/x', () => console.log('cb')); throw new Error('x')");
    assert_eq!(calls.len(), 1);
    assert_eq!(texts(&out), ["cb"]);
    assert_eq!(out.failures.len(), 1);
    assert!(out.failures[0].message.starts_with("Error: x"));
}

#[test]
fn promise_wrapper_resumes_before_next_script() {
    let (sender, _) = fake(|_| ok());
    let out = run_phase(input(
        vec![
            script(
                "collection",
                "(async () => {
                   const res = await new Promise(r => pm.sendRequest('https://a/x', (e, res) => r(res)));
                   pm.environment.set('a', String(res.code));
                 })();",
            ),
            script("request", "console.log(pm.environment.get('a'))"),
        ],
        Some(sender),
    ));
    no_failures(&out);
    assert_eq!(texts(&out), ["200"]);
}

#[test]
fn limit_is_twenty() {
    let (out, calls) = run(
        "for (let i = 0; i < 21; i++) pm.sendRequest('https://a/' + i, (e) => { if (e) console.log(e.message); });",
    );
    no_failures(&out);
    assert_eq!(calls.len(), 20);
    let limit = "too many pm.sendRequest calls in one phase (limit 20)";
    assert!(texts(&out).contains(&limit), "{:?}", texts(&out));
    assert_eq!(warns(&out), [format!("pm.sendRequest failed: {limit}")]);
}

/// The limit holds on the host side too: a script that replaces the
/// bootstrap's queue still gets at most 20 calls sent.
#[test]
fn limit_holds_when_the_queue_is_replaced() {
    let (out, calls) = run("let n = 0;\n\
         globalThis.__rc_send_next = () => n++ < 25\n\
           ? JSON.stringify({request: {method: 'GET', url: 'https://a/' + n, headers: [], body: {type: 'none'}}})\n\
           : null;\n\
         globalThis.__rc_send_done = (text) => console.log(JSON.parse(text).error || 'sent');");
    no_failures(&out);
    assert_eq!(calls.len(), 20);
    let limit = "too many pm.sendRequest calls in one phase (limit 20)";
    let warn = format!("pm.sendRequest failed: {limit}");
    let mut expected = vec!["sent"; 20];
    for _ in 0..5 {
        expected.extend([warn.as_str(), limit]);
    }
    assert_eq!(texts(&out), expected);
    assert_eq!(warns(&out), vec![warn.as_str(); 5]);
}

#[test]
fn transport_error_reaches_err_and_warns() {
    let (sender, _) = fake(|_| Err(ScriptHttpError::Failed("connect refused".into())));
    let out = run_phase(input(
        vec![script(
            "request",
            "pm.sendRequest('https://a/x', (e, r) => console.log(e instanceof Error, e.message, r === null))",
        )],
        Some(sender),
    ));
    no_failures(&out);
    assert_eq!(
        texts(&out),
        [
            "pm.sendRequest GET https://a/x failed: connect refused",
            "true connect refused true",
        ]
    );
    assert_eq!(out.console[0].level, ConsoleLevel::Warn);
    assert_eq!(out.exchanges.len(), 1);
    assert_eq!(out.exchanges[0].outcome, Err("connect refused".to_string()));
}

#[test]
fn no_callback_throws() {
    let (out, calls) = run("pm.sendRequest('https://a/x')");
    assert!(calls.is_empty());
    assert_eq!(out.failures.len(), 1);
    assert!(
        out.failures[0].message.starts_with(
            "TypeError: pm.sendRequest needs a callback (the Promise form is not supported)"
        ),
        "{}",
        out.failures[0].message
    );
}

#[test]
fn no_sender_throws() {
    let out = run_phase(input(
        vec![script("request", "pm.sendRequest('https://a/x', () => {})")],
        None,
    ));
    assert_eq!(out.failures.len(), 1);
    assert!(
        out.failures[0]
            .message
            .starts_with("Error: pm.sendRequest is not available here"),
        "{}",
        out.failures[0].message
    );
}

#[test]
fn exchange_redacts_auth_headers() {
    let (out, calls) = run(
        "pm.sendRequest({url: 'https://a/x', method: 'PUT', header: {
           authorization: 'Bearer raw', 'Proxy-Authorization': 'Basic raw', Cookie: 'sid=raw', 'X-Other': 'keep'}}, () => {})",
    );
    no_failures(&out);
    let raw = vec![
        pair("authorization", "Bearer raw"),
        pair("Proxy-Authorization", "Basic raw"),
        pair("Cookie", "sid=raw"),
        pair("X-Other", "keep"),
    ];
    assert_eq!(calls[0].headers, raw);
    let ex = &out.exchanges[0];
    assert_eq!(ex.phase, Phase::Pre);
    assert_eq!(ex.origin, "request");
    assert_eq!(ex.method, "PUT");
    assert_eq!(ex.url, "https://a/x");
    assert_eq!(
        ex.headers,
        vec![
            pair("authorization", REDACTED),
            pair("Proxy-Authorization", REDACTED),
            pair("Cookie", REDACTED),
            pair("X-Other", "keep"),
        ]
    );
    assert_eq!(
        ex.outcome,
        Ok(ExchangeStatus {
            status: 200,
            reason: "OK".into(),
            elapsed: Duration::from_millis(12),
        })
    );
}

#[test]
fn response_has_the_pm_response_shape() {
    let (out, _) = run(
        "pm.sendRequest('https://a/x', (e, r) => console.log(r.status, r.responseTime, r.responseSize,
           r.headers.get('content-type'), r.headers.has('Content-Type'), JSON.stringify(r.headers.toObject())))",
    );
    no_failures(&out);
    assert_eq!(
        texts(&out),
        [r#"OK 12 50 application/json true {"Content-Type":"application/json"}"#]
    );
}

#[test]
fn non_json_response_fails_in_the_callback() {
    let (sender, _) = fake(|_| Ok(ok_with(&[0xff, b'x'])));
    let out = run_phase(input(
        vec![script(
            "request",
            "pm.sendRequest('https://a/x', (e, r) => { console.log(r.text()); r.json(); })",
        )],
        Some(sender),
    ));
    assert_eq!(texts(&out), ["\u{fffd}x"]);
    assert_eq!(out.failures.len(), 1);
    assert_eq!(out.failures[0].kind, FailureKind::Error);
    assert!(out.failures[0].message.contains("JSONError"));
}

#[test]
fn oversized_response_is_out_of_memory() {
    let big = vec![b'a'; 16 * 1024 * 1024];
    let (sender, _) = fake(move |_| Ok(ok_with(&big)));
    let mut inp = input(
        vec![script(
            "request",
            "pm.sendRequest('https://a/x', (e, r) => console.log(r.text().length))",
        )],
        Some(sender),
    );
    inp.limits = Limits {
        memory_bytes: 8 * 1024 * 1024,
        ..Limits::default()
    };
    let out = run_phase(inp);
    assert_eq!(out.failures.len(), 1, "{:?}", out.failures);
    assert_eq!(out.failures[0].kind, FailureKind::OutOfMemory);
}

#[test]
fn report_absorbs_exchanges_and_reads_old_records() {
    let (out, _) = run("pm.sendRequest('https://a/x', () => {})");
    let mut report = ScriptReport::default();
    report.absorb(&out);
    assert_eq!(report.requests, out.exchanges);
    assert_eq!(report.requests.len(), 1);
    let old = r#"{"tests":[],"failures":[],"console":[],"console_dropped":0}"#;
    let report: ScriptReport = serde_json::from_str(old).unwrap();
    assert!(report.requests.is_empty());
}

#[test]
fn exchange_redacts_header_names_with_whitespace() {
    let (out, calls) = run(
        "pm.sendRequest({url: 'https://a/x', header: {'Authorization ': 'Basic raw', ' cookie': 'sid=raw'}}, () => {})",
    );
    no_failures(&out);
    assert_eq!(calls[0].headers[0].1, "Basic raw");
    assert_eq!(
        out.exchanges[0].headers,
        vec![pair("Authorization ", REDACTED), pair(" cookie", REDACTED)]
    );
}

/// A sender that sleeps for `wait`, then answers `ok()`.
fn slow(wait: Duration) -> ScriptSender {
    Arc::new(move |_| {
        std::thread::sleep(wait);
        ok()
    })
}

fn short_timeout(code: &str, sender: ScriptSender) -> PhaseOutput {
    let mut inp = input(vec![script("request", code)], Some(sender));
    inp.limits = Limits {
        timeout: Duration::from_millis(200),
        ..Limits::default()
    };
    run_phase(inp)
}

#[test]
fn network_wait_is_not_script_time() {
    let out = short_timeout(
        "pm.sendRequest('https://a/x', (e, r) => console.log('got', r.code))",
        slow(Duration::from_secs(1)),
    );
    no_failures(&out);
    assert_eq!(texts(&out), ["got 200"]);
}

#[test]
fn slow_js_after_wait_still_times_out() {
    let out = short_timeout(
        "pm.sendRequest('https://a/x', () => { const t = Date.now(); while (Date.now() - t < 500) {} })",
        slow(Duration::from_millis(400)),
    );
    assert_eq!(out.failures.len(), 1, "{:?}", out.failures);
    assert_eq!(out.failures[0].kind, FailureKind::Timeout);
}

#[test]
fn cancel_during_call_ends_phase() {
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let f = flag.clone();
    let sender: ScriptSender = Arc::new(move |_| {
        f.store(true, std::sync::atomic::Ordering::SeqCst);
        Err(ScriptHttpError::Cancelled)
    });
    let mut inp = input(
        vec![
            script(
                "request",
                "pm.sendRequest('https://a/x', (e) => console.log('callback', e))",
            ),
            script("next", "console.log('never')"),
        ],
        Some(sender),
    );
    let c = flag.clone();
    inp.cancelled = Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst));
    let out = run_phase(inp);
    assert!(out.cancelled);
    assert!(out.console.is_empty(), "{:?}", texts(&out));
    assert_eq!(out.failures.len(), 2, "{:?}", out.failures);
    assert_eq!(out.failures[0].kind, FailureKind::Cancelled);
    assert_eq!(out.failures[0].message, "cancelled");
    assert_eq!(out.failures[1].kind, FailureKind::Skipped);
    assert_eq!(
        out.failures[1].message,
        "skipped: an earlier script was cancelled"
    );
    assert_eq!(out.exchanges.len(), 1);
    assert_eq!(out.exchanges[0].outcome, Err("cancelled".to_string()));
}
