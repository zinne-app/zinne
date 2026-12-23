//! The `pm.*` API, the legacy globals and request mutation (Task 4).

use std::sync::Arc;
use std::time::Duration;

use indexmap::IndexMap;
use zinne_core::model::{Body, GraphQl, KeyValue, Method, Part, PartValue, Request};
use zinne_script::{
    FailureKind, Iteration, Limits, NextRequest, Phase, PhaseInput, PhaseOutput, Script,
    ScriptResponse, TestOutcome, VarOp, VarTarget, Vars, run_phase,
};

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled,
    }
}

fn base_request() -> Request {
    Request {
        name: "Get user".into(),
        method: Method::Get,
        url: "{{baseUrl}}/users/:id".into(),
        params: vec![kv("page", "1", true)],
        path_params: vec![kv("id", "42", true)],
        headers: vec![
            kv("Accept", "application/json", true),
            kv("X-Off", "old", false),
        ],
        ..Request::default()
    }
}

fn base_response() -> ScriptResponse {
    ScriptResponse {
        status: 200,
        reason: "OK".into(),
        headers: vec![
            (
                "Content-Type".into(),
                "application/json; charset=utf-8".into(),
            ),
            ("X-Count".into(), "3".into()),
        ],
        body: bytes::Bytes::from_static(br#"{"id":7,"name":"Ann"}"#),
        elapsed: Duration::from_millis(123),
    }
}

/// `p` is in every layer, `sp` from secrets down, `ep` from the environment file down.
fn base_vars() -> Vars {
    Vars {
        env_name: Some("dev".into()),
        local: map(&[("l", "local"), ("p", "local")]),
        runtime_env: map(&[("re", "runtime-dev"), ("p", "runtime-env")]),
        runtime_collection: map(&[("rc", "runtime-collection"), ("p", "runtime-coll")]),
        secrets: map(&[("s", "dev-secret"), ("p", "secret"), ("sp", "secret")]),
        environment: map(&[("e", "dev-env"), ("p", "env"), ("sp", "env"), ("ep", "env")]),
        collection: map(&[
            ("c", "collection"),
            ("p", "coll"),
            ("sp", "coll"),
            ("ep", "coll"),
        ]),
        data: IndexMap::new(),
    }
}

fn op(target: VarTarget, name: &str, value: Option<&str>) -> VarOp {
    VarOp {
        target,
        name: name.into(),
        value: value.map(str::to_owned),
    }
}

fn input(phase: Phase, code: &str, request: Request, vars: Vars) -> PhaseInput {
    PhaseInput {
        phase,
        scripts: vec![Script {
            origin: "request".into(),
            code: code.into(),
        }],
        request,
        response: (phase == Phase::Post).then(base_response),
        vars,
        limits: Limits::default(),
        cancelled: Arc::new(|| false),
        iteration: Iteration::default(),
        sender: None,
    }
}

struct Row {
    name: &'static str,
    phase: Phase,
    script: &'static str,
    request: Request,
    response: Option<ScriptResponse>,
    vars: Vars,
    console: Option<Vec<&'static str>>,
    ops: Vec<VarOp>,
    tests: Vec<(&'static str, TestOutcome)>,
    /// Message prefixes of the expected script failures.
    failures: Vec<&'static str>,
    check: Option<fn(&PhaseOutput)>,
    /// Scripts run after `script` in the same phase.
    then: Vec<&'static str>,
}

impl Row {
    fn new(name: &'static str, script: &'static str) -> Row {
        Row {
            name,
            phase: Phase::Pre,
            script,
            request: base_request(),
            response: None,
            vars: base_vars(),
            console: None,
            ops: vec![],
            tests: vec![],
            failures: vec![],
            check: None,
            then: vec![],
        }
    }
    fn then(mut self, script: &'static str) -> Row {
        self.then.push(script);
        self
    }
    fn post(mut self) -> Row {
        self.phase = Phase::Post;
        self.response = Some(base_response());
        self
    }
    fn console(mut self, lines: &[&'static str]) -> Row {
        self.console = Some(lines.to_vec());
        self
    }
    fn ops(mut self, ops: Vec<VarOp>) -> Row {
        self.ops = ops;
        self
    }
    fn tests(mut self, tests: Vec<(&'static str, TestOutcome)>) -> Row {
        self.tests = tests;
        self
    }
    fn fails(mut self, prefixes: &[&'static str]) -> Row {
        self.failures = prefixes.to_vec();
        self
    }
    fn check(mut self, f: fn(&PhaseOutput)) -> Row {
        self.check = Some(f);
        self
    }
    fn request(mut self, r: Request) -> Row {
        self.request = r;
        self
    }
    fn vars(mut self, v: Vars) -> Row {
        self.vars = v;
        self
    }
    fn body(mut self, body: &'static [u8]) -> Row {
        if let Some(r) = &mut self.response {
            r.body = bytes::Bytes::from_static(body);
        }
        self
    }

    fn run(self) {
        let name = self.name;
        let mut inp = input(self.phase, self.script, self.request, self.vars);
        inp.response = self.response;
        for (i, code) in self.then.iter().enumerate() {
            inp.scripts.push(Script {
                origin: format!("then{i}"),
                code: (*code).into(),
            });
        }
        let out = run_phase(inp);
        let messages: Vec<&str> = out.failures.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(
            messages.len(),
            self.failures.len(),
            "{name}: failures {messages:#?}"
        );
        for (m, prefix) in messages.iter().zip(&self.failures) {
            assert!(m.starts_with(prefix), "{name}: {m:?} !~ {prefix:?}");
        }
        if let Some(lines) = self.console {
            let got: Vec<&str> = out.console.iter().map(|e| e.text.as_str()).collect();
            assert_eq!(got, lines, "{name}: console");
        }
        assert_eq!(out.ops, self.ops, "{name}: ops");
        let tests: Vec<(&str, TestOutcome)> = out
            .tests
            .iter()
            .map(|t| (t.name.as_str(), t.outcome.clone()))
            .collect();
        assert_eq!(tests, self.tests, "{name}: tests");
        if let Some(check) = self.check {
            check(&out);
        }
    }
}

fn failed(m: &str) -> TestOutcome {
    TestOutcome::Failed(m.into())
}

#[test]
fn pm_api_table() {
    use TestOutcome::{Passed, Skipped};
    use VarTarget::{Collection, Env, Local};
    let rows = vec![
        // --- Tests ---
        Row::new(
            "pm.test outcomes",
            r#"
            pm.test('pass', function () {});
            pm.test('assertion', function () {
                const e = new Error('expected 1 to equal 2'); e.name = 'AssertionError'; throw e;
            });
            pm.test('type error', function () { null.x; });
            pm.test('custom', function () { throw new RangeError('far'); });
            pm.test('non-error', function () { throw 'plain'; });
            pm.test('number', function () { throw 42; });
            "#,
        )
        .tests(vec![
            ("pass", Passed),
            ("assertion", failed("expected 1 to equal 2")),
            ("type error", failed("TypeError: cannot read property 'x' of null")),
            ("custom", failed("RangeError: far")),
            ("non-error", failed("plain")),
            ("number", failed("42")),
        ]),
        Row::new(
            "pm.test with a done parameter",
            "pm.test('d', function (done) { console.log(typeof done); done(); })",
        )
        .tests(vec![("d", Passed)])
        .console(&["function"]),
        Row::new(
            "pm.test.skip does not call fn",
            "pm.test.skip('later', function () { console.log('called') })",
        )
        .tests(vec![("later", Skipped)])
        .console(&[]),
        Row::new(
            "async pm.test records its settlement",
            "pm.test('a', async function () { await null; throw new Error('late') }); \
             pm.test('b', async function () { await null })",
        )
        .tests(vec![("a", failed("Error: late")), ("b", Passed)]),
        // --- Legacy tests ---
        Row::new(
            "tests[] in key order",
            "tests['ok'] = 1 === 1; tests['bad'] = 0; tests['str'] = 'x'",
        )
        .tests(vec![("ok", Passed), ("bad", failed("false")), ("str", Passed)]),
        // --- pm.response ---
        Row::new(
            "pm.response fields",
            "console.log(pm.response.code, pm.response.status, pm.response.responseTime, \
             pm.response.responseSize); console.log(pm.response.text()); \
             console.log(pm.response.json().name)",
        )
        .post()
        .console(&["200 OK 123 21", r#"{"id":7,"name":"Ann"}"#, "Ann"]),
        Row::new(
            "pm.response.headers",
            "const h = pm.response.headers; \
             console.log(h.get('content-type'), h.has('X-COUNT'), h.has('nope'), h.get('nope')); \
             console.log(JSON.stringify(h.toObject())); console.log(JSON.stringify(h.all()))",
        )
        .post()
        .console(&[
            "application/json; charset=utf-8 true false undefined",
            r#"{"Content-Type":"application/json; charset=utf-8","X-Count":"3"}"#,
            r#"[{"key":"Content-Type","value":"application/json; charset=utf-8"},{"key":"X-Count","value":"3"}]"#,
        ]),
        Row::new(
            "pm.response.json() on invalid JSON throws JSONError",
            "try { pm.response.json() } catch (e) { console.log(e.name, e instanceof Error) } \
             pm.test('json', function () { pm.response.json() })",
        )
        .post()
        .body(b"not json")
        .console(&["JSONError true"])
        .tests(vec![("json", failed("JSONError: unexpected token: 'not'"))]),
        Row::new(
            "the response is undefined in the pre phase",
            "console.log(typeof pm.response, typeof responseBody, typeof responseCode, \
             typeof responseTime, typeof responseHeaders)",
        )
        .console(&["undefined undefined undefined undefined undefined"]),
        // --- pm.info ---
        Row::new(
            "pm.info in the pre phase",
            "console.log(pm.info.eventName, pm.info.requestName, pm.info.iteration)",
        )
        .console(&["prerequest Get user 0"]),
        Row::new("pm.info in the post phase", "console.log(pm.info.eventName)")
            .post()
            .console(&["test"]),
        // --- Variables ---
        Row::new(
            "pm.environment.get of a secret is the real value",
            "console.log(pm.environment.get('s'))",
        )
        .console(&["dev-secret"]),
        Row::new(
            "set then get in the same script",
            "pm.environment.set('t', 'x'); console.log(pm.environment.get('t'), pm.variables.get('t'))",
        )
        .ops(vec![op(Env, "t", Some("x"))])
        .console(&["x x"]),
        Row::new(
            "unset then has is false",
            "pm.environment.set('t', 'x'); pm.environment.unset('t'); \
             console.log(pm.environment.has('t'), pm.environment.get('t'), pm.environment.has('e'))",
        )
        .ops(vec![op(Env, "t", Some("x")), op(Env, "t", None)])
        .console(&["false undefined true"]),
        Row::new(
            "unset shows a committed value through again",
            "pm.environment.set('e', 'rt'); console.log(pm.environment.get('e')); \
             pm.environment.unset('e'); console.log(pm.environment.get('e'))",
        )
        .ops(vec![op(Env, "e", Some("rt")), op(Env, "e", None)])
        .console(&["rt", "dev-env"]),
        Row::new(
            "collectionVariables.get falls back to [vars]",
            "console.log(pm.collectionVariables.get('rc'), pm.collectionVariables.get('c'), \
             pm.collectionVariables.get('e'), pm.globals.get('c'))",
        )
        .console(&["runtime-collection collection undefined collection"]),
        Row::new(
            "globals.set and collectionVariables.set write the collection",
            "pm.globals.set('g', 'G'); pm.collectionVariables.set('k', 'K'); \
             console.log(pm.collectionVariables.get('g'), pm.globals.get('k'))",
        )
        .ops(vec![
            op(Collection, "g", Some("G")),
            op(Collection, "k", Some("K")),
        ])
        .console(&["G K"]),
        Row::new(
            "variables.set is run-local",
            "pm.variables.set('v', 'V'); console.log(pm.variables.get('v'), pm.environment.get('v'))",
        )
        .ops(vec![op(Local, "v", Some("V"))])
        .console(&["V undefined"]),
        Row::new(
            "variables.get priority",
            "const g = n => pm.variables.get(n); console.log(g('p'), g('sp'), g('ep')); \
             pm.variables.unset('p'); console.log(g('p')); \
             pm.environment.unset('p'); console.log(g('p')); \
             pm.collectionVariables.unset('p'); console.log(g('p'))",
        )
        .ops(vec![
            op(Local, "p", None),
            op(Env, "p", None),
            op(Collection, "p", None),
        ])
        .console(&["local secret env", "runtime-env", "runtime-coll", "secret"]),
        Row::new(
            "environment.set without an active env records Env (the runner maps it)",
            "pm.environment.set('t', '1'); console.log(pm.environment.name, \
             pm.environment.get('t'), pm.collectionVariables.get('t'), pm.environment.get('rc'), \
             pm.environment.get('e'))",
        )
        .vars(Vars {
            env_name: None,
            runtime_env: IndexMap::new(),
            secrets: IndexMap::new(),
            environment: IndexMap::new(),
            ..base_vars()
        })
        .ops(vec![op(Env, "t", Some("1"))])
        .console(&["undefined 1 1 runtime-collection undefined"]),
        Row::new("pm.environment.name", "console.log(pm.environment.name)").console(&["dev"]),
        Row::new(
            "toObject is the merged scope",
            "console.log(JSON.stringify(pm.environment.toObject())); \
             console.log(JSON.stringify(pm.collectionVariables.toObject()))",
        )
        .vars(Vars {
            env_name: Some("dev".into()),
            runtime_env: map(&[("a", "rt")]),
            secrets: map(&[("s", "sec")]),
            environment: map(&[("a", "file"), ("b", "file")]),
            runtime_collection: map(&[("c", "rt")]),
            collection: map(&[("c", "file"), ("d", "file")]),
            ..Vars::default()
        })
        .console(&[
            r#"{"a":"rt","b":"file","s":"sec"}"#,
            r#"{"c":"rt","d":"file"}"#,
        ]),
        Row::new(
            "set stores strings",
            "pm.variables.set('n', 1); pm.variables.set('o', {a: 1}); pm.variables.set('u', undefined); \
             pm.variables.set('b', true); pm.variables.set('arr', [1, 'x']); \
             console.log(typeof pm.variables.get('n'))",
        )
        .ops(vec![
            op(Local, "n", Some("1")),
            op(Local, "o", Some(r#"{"a":1}"#)),
            op(Local, "u", Some("")),
            op(Local, "b", Some("true")),
            op(Local, "arr", Some(r#"[1,"x"]"#)),
        ])
        .console(&["string"]),
        Row::new(
            "replaceIn",
            "console.log(pm.variables.replaceIn('{{a}}-{{$guid}}')); \
             console.log(pm.variables.replaceIn('{{zz}} {{loop}}'))",
        )
        .vars(Vars {
            local: map(&[("a", "{{b}}"), ("loop", "{{loop}}")]),
            collection: map(&[("b", "B")]),
            ..Vars::default()
        })
        .check(|out| {
            let first = &out.console[0].text;
            let guid = first.strip_prefix("B-").expect(first);
            assert_eq!(guid.len(), 36, "{first}");
            assert_eq!(guid.matches('-').count(), 4, "{first}");
            assert_eq!(out.console[1].text, "{{zz}} {{loop}}");
        }),
        Row::new(
            "scope replaceIn uses that scope's view",
            "console.log(pm.environment.replaceIn('{{e}} {{c}} {{l}} {{n}}')); \
             console.log(pm.collectionVariables.replaceIn('{{e}} {{c}} {{l}}')); \
             console.log(pm.globals.replaceIn('{{c}}-{{$randomBoolean}}').slice(0, 5)); \
             console.log(pm.variables.replaceIn('{{e}} {{c}} {{l}}')); \
             console.log(pm.environment.replaceIn(5))",
        )
        .vars(Vars {
            env_name: Some("dev".into()),
            local: map(&[("l", "local")]),
            environment: map(&[("e", "env"), ("n", "{{e}}!")]),
            collection: map(&[("c", "coll")]),
            ..Vars::default()
        })
        .console(&[
            "env {{c}} {{l}} env!",
            "{{e}} coll {{l}}",
            "coll-",
            "env coll local",
            "5",
        ]),
        // --- pm.request ---
        Row::new(
            "pm.request is the template",
            "console.log(pm.request.url.toString(), pm.request.method, pm.request.name); \
             console.log(pm.request.url.query.get('page'), pm.request.url.variables.get('id'), \
             pm.request.headers.get('accept'), pm.request.headers.has('X-Off'), String(pm.request.url))",
        )
        .console(&[
            "{{baseUrl}}/users/:id?page=1 GET Get user",
            "1 42 application/json false {{baseUrl}}/users/:id?page=1",
        ]),
        Row::new(
            "headers add, upsert, remove",
            "pm.request.headers.add({key: 'X-New', value: '1'}); \
             pm.request.headers.upsert({key: 'x-off', value: 'new'}); \
             pm.request.headers.remove('accept'); \
             console.log(JSON.stringify(pm.request.headers.toObject()))",
        )
        .console(&[r#"{"X-Off":"new","X-New":"1"}"#])
        .check(|out| {
            assert_eq!(
                out.request.headers,
                vec![kv("X-Off", "new", true), kv("X-New", "1", true)]
            );
        }),
        Row::new(
            "assigning a URL moves its query into params",
            "pm.request.url = 'https://x/a?b=1&c=two%20words#frag'; \
             console.log(pm.request.url.toString())",
        )
        .console(&["https://x/a?b=1&c=two words"])
        .check(|out| {
            assert_eq!(out.request.url, "https://x/a");
            assert_eq!(
                out.request.params,
                vec![kv("b", "1", true), kv("c", "two words", true)]
            );
            assert!(out.request.path_params.is_empty());
        }),
        Row::new(
            "url.update keeps path params by name",
            "pm.request.url.update('{{baseUrl}}/v2/users/:id/:tab'); \
             console.log(JSON.stringify(pm.request.url.variables.toObject()))",
        )
        .console(&[r#"{"id":"42","tab":""}"#])
        .check(|out| {
            assert_eq!(out.request.url, "{{baseUrl}}/v2/users/:id/:tab");
            assert!(out.request.params.is_empty());
            assert_eq!(
                out.request.path_params,
                vec![kv("id", "42", true), kv("tab", "", true)]
            );
        }),
        Row::new(
            "query add, upsert, remove",
            "pm.request.url.query.add({key: 'c', value: '2'}); \
             pm.request.url.query.upsert({key: 'page', value: '3'}); \
             console.log(pm.request.url.toString())",
        )
        .console(&["{{baseUrl}}/users/:id?page=3&c=2"])
        .check(|out| {
            assert_eq!(
                out.request.params,
                vec![kv("page", "3", true), kv("c", "2", true)]
            );
        }),
        Row::new(
            "url.variables.upsert",
            "pm.request.url.variables.upsert({key: 'id', value: '7'}); \
             pm.request.url.variables.upsert({key: 'nope', value: 'x'}); \
             console.log(pm.request.url.variables.get('nope'), pm.request.url.variables.has('nope'))",
        )
        .console(&["undefined false"])
        .check(|out| {
            assert_eq!(out.request.path_params, vec![kv("id", "7", true)]);
        }),
        Row::new(
            "a later script undoes a header add",
            "pm.request.headers.add({key: 'X-A', value: '1'})",
        )
        .then("pm.request.headers.remove('X-A')")
        .check(|out| assert_eq!(out.request, base_request())),
        Row::new(
            "a later script reverts the URL and method",
            "pm.request.url = 'https://x/a?b=1'; pm.request.method = 'POST'",
        )
        .then("pm.request.url = '{{baseUrl}}/users/:id?page=1'; pm.request.method = 'GET'")
        .check(|out| assert_eq!(out.request, base_request())),
        Row::new(
            "a disabled path param survives a header change",
            "pm.request.headers.add({key: 'X-A', value: '1'})",
        )
        .request(Request {
            url: "{{baseUrl}}/users/:id/:tab".into(),
            path_params: vec![kv("id", "42", false), kv("tab", "t", true)],
            ..base_request()
        })
        .check(|out| {
            assert_eq!(
                out.request.path_params,
                vec![kv("id", "42", false), kv("tab", "t", true)]
            );
            assert_eq!(out.request.headers.last(), Some(&kv("X-A", "1", true)));
        }),
        Row::new(
            "body.raw on a body without one takes the language from Content-Type",
            "pm.request.body.raw = '<a/>'",
        )
        .request(Request {
            headers: vec![kv("Content-Type", "application/xml", true)],
            ..base_request()
        })
        .check(|out| assert_eq!(out.request.body, Body::Xml("<a/>".into()))),
        Row::new(
            "body.raw on a urlencoded body takes the language from Content-Type",
            "pm.request.body.raw = '{}'",
        )
        .request(Request {
            headers: vec![kv("Content-Type", "application/json", true)],
            body: Body::FormUrlEncoded(vec![kv("a", "1", true)]),
            ..base_request()
        })
        .check(|out| assert_eq!(out.request.body, Body::Json("{}".into()))),
        Row::new(
            "body.raw without a Content-Type is text",
            "pm.request.body.raw = 'hi'",
        )
        .check(|out| assert_eq!(out.request.body, Body::Text("hi".into()))),
        Row::new(
            "body.toJSON copies formdata",
            "const j = pm.request.body.toJSON(); j.formdata[0].value = 'changed'; j.formdata.push({}); \
             console.log(JSON.stringify(pm.request.body.toJSON().formdata))",
        )
        .request(Request {
            body: Body::Multipart(vec![Part {
                name: "f".into(),
                value: PartValue::Text("v".into()),
                enabled: true,
            }]),
            ..base_request()
        })
        .console(&[r#"[{"key":"f","type":"text","value":"v","disabled":false}]"#]),
        Row::new(
            "body.toJSON copies the file",
            "const j = pm.request.body.toJSON(); j.file.src = 'other'; \
             console.log(pm.request.body.toJSON().file.src, pm.request.body.file.src)",
        )
        .request(Request {
            body: Body::File("data.bin".into()),
            ..base_request()
        })
        .console(&["data.bin data.bin"]),
        Row::new(
            "an async pm.test that never settles fails",
            "pm.test('never', function () { return new Promise(function () {}) })",
        )
        .then("pm.test('next', function () {})")
        .tests(vec![
            ("never", failed("test did not complete")),
            ("next", Passed),
        ]),
        Row::new(
            "an async pm.test settling in a later script is not recorded twice",
            "let resolve; globalThis.p = new Promise(r => { resolve = r }); globalThis.go = resolve; \
             pm.test('late', function () { return p })",
        )
        .then("go()")
        .tests(vec![("late", failed("test did not complete"))]),
        Row::new(
            "responseBody is not enumerable",
            "console.log(Object.keys(globalThis).indexOf('responseBody'), typeof responseBody)",
        )
        .post()
        .console(&["-1 string"]),
        Row::new("method assignment", "pm.request.method = 'POST'").check(|out| {
            assert_eq!(out.request.method, Method::Post);
        }),
        Row::new(
            "body.raw keeps the raw kind",
            "pm.request.body.raw = '{}'; console.log(pm.request.body.mode)",
        )
        .request(Request {
            body: Body::Json("[]".into()),
            ..base_request()
        })
        .console(&["raw"])
        .check(|out| assert_eq!(out.request.body, Body::Json("{}".into()))),
        Row::new(
            "body.update and urlencoded",
            "pm.request.body.update({mode: 'raw', raw: 'text'}); console.log(pm.request.body.raw); \
             pm.request.body.urlencoded = [{key: 'a', value: '1'}, {key: 'b', value: '2', disabled: true}]; \
             console.log(pm.request.body.mode, pm.request.body.urlencoded.get('a'))",
        )
        .console(&["text", "urlencoded 1"])
        .check(|out| {
            assert_eq!(
                out.request.body,
                Body::FormUrlEncoded(vec![kv("a", "1", true), kv("b", "2", false)])
            );
        }),
        Row::new(
            "a graphql body can be read and changed field by field",
            "const g = pm.request.body.graphql; console.log(pm.request.body.mode, g.query, g.variables); \
             g.variables = {x: 2}; g.operationName = 'B'; \
             console.log(JSON.stringify(pm.request.body.toJSON()))",
        )
        .request(Request {
            body: Body::GraphQl(Box::new(GraphQl {
                query: "{ a }".into(),
                variables: "{\"x\": 1}".into(),
                operation: String::new(),
 connection: String::new(),
})),
            ..base_request()
        })
        .console(&[
            "graphql { a } {\"x\": 1}",
            r#"{"mode":"graphql","graphql":{"query":"{ a }","variables":"{\"x\":2}","operationName":"B"}}"#,
        ])
        .check(|out| {
            assert_eq!(
                out.request.body,
                Body::GraphQl(Box::new(GraphQl {
                    query: "{ a }".into(),
                    variables: "{\"x\":2}".into(),
                    operation: "B".into(),
 connection: String::new(),
}))
            );
        }),
        Row::new(
            "body.update takes a graphql body",
            "pm.request.body.update({mode: 'graphql', graphql: {query: '{ b }', variables: null}})",
        )
        .check(|out| {
            assert_eq!(
                out.request.body,
                Body::GraphQl(Box::new(GraphQl {
                    query: "{ b }".into(),
                    ..GraphQl::default()
}))
            );
        }),
        Row::new("a graphql body must be an object", "pm.request.body.graphql = '{ a }'")
            .fails(&["TypeError: pm.request.body.graphql takes an object"]),
        Row::new("multipart bodies are read-only", "pm.request.body.raw = 'x'")
            .request(Request {
                body: Body::Multipart(vec![Part {
                    name: "f".into(),
                    value: PartValue::Text("v".into()),
                    enabled: true,
                }]),
                ..base_request()
            })
            .fails(&["TypeError: pm.request.body is read-only"]),
        Row::new(
            "every mutator throws in the post phase",
            r#"
            const r = pm.request;
            const attempts = [
                () => { r.url = 'https://x' },
                () => r.url.update('https://x'),
                () => r.url.query.add({key: 'a', value: '1'}),
                () => r.url.query.upsert({key: 'a', value: '1'}),
                () => r.url.query.remove('page'),
                () => r.url.variables.upsert({key: 'id', value: '1'}),
                () => { r.method = 'POST' },
                () => r.headers.add({key: 'a', value: '1'}),
                () => r.headers.upsert({key: 'a', value: '1'}),
                () => r.headers.remove('Accept'),
                () => { r.body.raw = 'x' },
                () => { r.body.urlencoded = [] },
                () => r.body.update('x'),
            ];
            let n = 0;
            for (const a of attempts) {
                try { a() } catch (e) {
                    if (e instanceof TypeError && e.message === 'pm.request is read-only after the request is sent') n++;
                }
            }
            console.log(n, attempts.length, r.method);
            r.method = 'PUT';
            "#,
        )
        .post()
        .console(&["13 13 GET"])
        .fails(&["TypeError: pm.request is read-only after the request is sent"])
        .check(|out| assert_eq!(out.request, base_request())),
        // --- Legacy globals ---
        Row::new(
            "legacy response globals",
            "console.log(responseCode.code, responseCode.name, responseTime, responseBody, \
             responseHeaders['X-Count'])",
        )
        .post()
        .console(&[r#"200 OK 123 {"id":7,"name":"Ann"} 3"#]),
        Row::new(
            "environment and globals snapshots",
            "console.log(environment.e, environment.s, globals.c, globals.rc, typeof environment.c)",
        )
        .console(&["dev-env dev-secret collection runtime-collection undefined"]),
        Row::new(
            "postman.* variable functions",
            "postman.setEnvironmentVariable('a', 1); console.log(postman.getEnvironmentVariable('a')); \
             postman.clearEnvironmentVariable('a'); \
             postman.setGlobalVariable('g', 'G'); console.log(postman.getGlobalVariable('g')); \
             postman.clearGlobalVariable('g')",
        )
        .ops(vec![
            op(Env, "a", Some("1")),
            op(Env, "a", None),
            op(Collection, "g", Some("G")),
            op(Collection, "g", None),
        ])
        .console(&["1", "G"]),
        Row::new(
            "legacy request global",
            "console.log(request.url, request.method, request.name, JSON.stringify(request.headers))",
        )
        .console(&[r#"{{baseUrl}}/users/:id?page=1 GET Get user {"Accept":"application/json"}"#]),
        Row::new(
            "String.prototype.has",
            "console.log('abc'.has('b'), 'abc'.has('z'))",
        )
        .console(&["true false"]),
        // --- Unsupported ---
        Row::new("pm.sendRequest throws", "pm.sendRequest('https://x', () => {})").fails(&[
            "Error: pm.sendRequest is not available here",
        ]),
    ];
    for row in rows {
        row.run();
    }
}

#[test]
fn mutations_carry_across_scripts_and_legacy_tests_are_per_script() {
    let mut inp = input(Phase::Pre, "", base_request(), base_vars());
    inp.scripts = vec![
        Script {
            origin: "collection".into(),
            code: "pm.request.headers.add({key: 'X-A', value: '1'}); tests['first'] = true".into(),
        },
        Script {
            origin: "request".into(),
            code: "pm.request.headers.upsert({key: 'X-A', value: '2'}); tests['second'] = false; \
                   console.log(Object.keys(tests).length)"
                .into(),
        },
    ];
    let out = run_phase(inp);
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    let names: Vec<(&str, &str)> = out
        .tests
        .iter()
        .map(|t| (t.origin.as_str(), t.name.as_str()))
        .collect();
    assert_eq!(names, vec![("collection", "first"), ("request", "second")]);
    assert_eq!(out.console[0].text, "1");
    assert_eq!(out.request.headers.last(), Some(&kv("X-A", "2", true)));
}

#[test]
fn untouched_request_is_returned_as_is() {
    // Stale path params and a header with odd spacing survive a script that changes nothing.
    let req = Request {
        path_params: vec![kv("gone", "1", true), kv("id", "42", true)],
        ..base_request()
    };
    let out = run_phase(input(
        Phase::Pre,
        "pm.request.url.toString()",
        req.clone(),
        base_vars(),
    ));
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    assert_eq!(out.request, req);
}

fn huge(code: &str) -> PhaseOutput {
    let mut inp = input(Phase::Post, code, base_request(), Vars::default());
    inp.limits.memory_bytes = 8 * 1024 * 1024;
    inp.response = Some(ScriptResponse {
        body: bytes::Bytes::from(vec![b'a'; 50_000_000]),
        ..base_response()
    });
    run_phase(inp)
}

#[test]
fn logging_globals_does_not_read_the_body() {
    let out = huge(
        "console.log(Object.keys(globalThis).length > 0); JSON.stringify(Object.assign({}, globalThis))",
    );
    assert!(out.failures.is_empty(), "{:?}", out.failures);
}

#[test]
fn body_is_lazy() {
    let out = huge("if (pm.response.code !== 200) throw new Error('code')");
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    let out = huge("pm.response.text()");
    assert_eq!(out.failures.len(), 1, "{:?}", out.failures);
    assert_eq!(out.failures[0].kind, FailureKind::OutOfMemory);
}

const NEWMAN_DISABLED_AND_DUPLICATES: &str = include_str!(
    "../../zinne-postman/tests/fixtures/postman/disabled-and-duplicates.postman_collection.json"
);

#[test]
fn newman_disabled_duplicates_script_passes() {
    let doc: serde_json::Value = serde_json::from_str(NEWMAN_DISABLED_AND_DUPLICATES).unwrap();
    let event = &doc["item"][0]["event"][0];
    assert_eq!(event["listen"], "test");
    let code = event["script"]["exec"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let vars = Vars {
        env_name: Some("imported".into()),
        environment: map(&[("oneDisabled", "1"), ("duplicate", "2")]),
        ..Vars::default()
    };
    let mut inp = input(Phase::Post, "", base_request(), vars);
    inp.scripts = vec![Script {
        origin: "request".into(),
        code,
    }];
    let out = run_phase(inp);
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    let tests: Vec<(&str, &TestOutcome)> = out
        .tests
        .iter()
        .map(|t| (t.name.as_str(), &t.outcome))
        .collect();
    assert_eq!(
        tests,
        vec![
            ("Disabled variable", &TestOutcome::Passed),
            ("1 Enabled and 1 Disabled variable", &TestOutcome::Passed),
            ("Duplicate variable", &TestOutcome::Passed),
        ]
    );
}

fn next_request_of(phase: Phase, scripts: &[&str]) -> (Option<NextRequest>, PhaseOutput) {
    let mut inp = input(phase, scripts[0], base_request(), base_vars());
    if phase == Phase::Post {
        inp.response = Some(base_response());
    }
    for (i, code) in scripts.iter().enumerate().skip(1) {
        inp.scripts.push(Script {
            origin: format!("then{i}"),
            code: (*code).into(),
        });
    }
    let out = run_phase(inp);
    (out.next_request.clone(), out)
}

#[test]
fn set_next_request_name() {
    let (next, _) = next_request_of(Phase::Post, &[r#"pm.setNextRequest("Login")"#]);
    assert_eq!(next, Some(NextRequest::Name("Login".into())));
}

#[test]
fn set_next_request_null_stops() {
    let (next, _) = next_request_of(Phase::Post, &["pm.setNextRequest(null)"]);
    assert_eq!(next, Some(NextRequest::Stop));
}

#[test]
fn set_next_request_last_call_wins() {
    let (next, _) = next_request_of(
        Phase::Post,
        &[r#"pm.setNextRequest("A")"#, r#"pm.setNextRequest("B")"#],
    );
    assert_eq!(next, Some(NextRequest::Name("B".into())));
}

#[test]
fn set_next_request_counts_when_script_throws_after() {
    let (next, out) = next_request_of(
        Phase::Post,
        &[r#"pm.setNextRequest("A"); throw new Error("x")"#],
    );
    assert_eq!(out.failures.len(), 1);
    assert_eq!(next, Some(NextRequest::Name("A".into())));
}

#[test]
fn legacy_postman_set_next_request() {
    let (next, _) = next_request_of(Phase::Post, &[r#"postman.setNextRequest("A")"#]);
    assert_eq!(next, Some(NextRequest::Name("A".into())));
}

#[test]
fn not_called_is_none() {
    let (next, _) = next_request_of(Phase::Post, &["pm.test('t', () => {})"]);
    assert_eq!(next, None);
    let empty = run_phase(input(Phase::Pre, "", base_request(), base_vars()));
    assert_eq!(empty.next_request, None);
}

#[test]
fn info_iteration_count_is_one() {
    let (_, out) = next_request_of(
        Phase::Post,
        &["pm.test(String(pm.info.iterationCount), () => {})"],
    );
    assert_eq!(out.tests[0].name, "1");
}

fn data_row(pairs: &[(&str, serde_json::Value)]) -> IndexMap<String, serde_json::Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn names_with_data(
    data: IndexMap<String, serde_json::Value>,
    iteration: Iteration,
    code: &str,
    vars: Vars,
) -> Vec<String> {
    let mut inp = input(Phase::Pre, code, base_request(), Vars { data, ..vars });
    inp.iteration = iteration;
    let out = run_phase(inp);
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    out.tests.into_iter().map(|t| t.name).collect()
}

fn names_of(data: IndexMap<String, serde_json::Value>, code: &str) -> Vec<String> {
    names_with_data(data, Iteration::default(), code, Vars::default())
}

#[test]
fn iteration_data_get_typed() {
    let d = data_row(&[("user", "a".into()), ("n", 2.into())]);
    let names = names_of(
        d,
        r#"pm.test(typeof pm.iterationData.get("n") + ":" + pm.iterationData.get("user"), () => {})"#,
    );
    assert_eq!(names, ["number:a"]);
}

#[test]
fn iteration_data_has_toobject_tojson() {
    let d = data_row(&[("user", "a".into()), ("user name", "b".into())]);
    let code = r#"
pm.test(String(pm.iterationData.has("user")), () => {});
pm.test(String(pm.iterationData.has("nope")), () => {});
pm.test(String(JSON.stringify(pm.iterationData.toObject()) == JSON.stringify(pm.iterationData.toJSON())), () => {});
pm.test(JSON.stringify(pm.iterationData.toObject()), () => {});
pm.test(pm.iterationData.get("user name"), () => {});
"#;
    let names = names_of(d, code);
    assert_eq!(names[..3], ["true", "false", "true"]);
    assert!(names[3].contains(r#""user":"a""#), "{names:?}");
    assert_eq!(names[4], "b");
}

#[test]
fn iteration_data_replace_in() {
    let d = data_row(&[("user", "a".into())]);
    let vars = Vars {
        environment: map(&[("env_only", "e")]),
        ..Vars::default()
    };
    let names = names_with_data(
        d,
        Iteration::default(),
        r#"pm.test(pm.iterationData.replaceIn("hi {{user}} {{env_only}}"), () => {})"#,
        vars,
    );
    assert_eq!(names, ["hi a {{env_only}}"]);
}

#[test]
fn legacy_data_object() {
    let d = data_row(&[("user", "a".into()), ("user name", "b".into())]);
    let names = names_of(d, r#"pm.test(data.user + data["user name"], () => {})"#);
    assert_eq!(names, ["ab"]);
}

#[test]
fn variables_get_sees_data() {
    let vars = Vars {
        environment: map(&[("user", "e")]),
        ..Vars::default()
    };
    let d = data_row(&[
        ("user", "a".into()),
        ("n", 2.into()),
        ("nil", serde_json::Value::Null),
    ]);
    let code = r#"
pm.test(pm.variables.get("user"), () => {});
pm.test(pm.variables.get("n") + typeof pm.variables.get("n"), () => {});
pm.test("[" + pm.variables.get("nil") + "]", () => {});
pm.variables.set("user", "l");
pm.test(pm.variables.get("user"), () => {});
"#;
    let names = names_with_data(d, Iteration::default(), code, vars);
    assert_eq!(names, ["a", "2string", "[]", "l"]);
}

#[test]
fn data_layer_text_matches_value_text() {
    let d = data_row(&[
        ("f", serde_json::json!(1.0)),
        ("o", serde_json::json!({"a": [1, 2]})),
        ("b", serde_json::json!(true)),
    ]);
    let code = r#"pm.test(pm.variables.replaceIn("{{f}}|{{o}}|{{b}}"), () => {})"#;
    let names = names_of(d, code);
    assert_eq!(names, [r#"1.0|{"a":[1,2]}|true"#]);
}

#[test]
fn environment_set_does_not_change_data() {
    let d = data_row(&[("user", "a".into())]);
    let vars = Vars {
        env_name: Some("dev".into()),
        ..Vars::default()
    };
    let code = r#"
pm.environment.set("user", "z");
pm.test(pm.variables.get("user") + pm.environment.get("user"), () => {});
"#;
    let names = names_with_data(d, Iteration::default(), code, vars);
    assert_eq!(names, ["az"]);
}

#[test]
fn info_iteration_values() {
    let names = names_with_data(
        IndexMap::new(),
        Iteration { index: 2, count: 5 },
        "pm.test(pm.info.iteration + '/' + pm.info.iterationCount, () => {})",
        Vars::default(),
    );
    assert_eq!(names, ["2/5"]);
}

#[test]
fn send_defaults() {
    let code = r#"
pm.test(String(pm.info.iteration === 0 && pm.info.iterationCount === 1), () => {});
pm.test(String(pm.iterationData.get("x") === undefined), () => {});
pm.test(JSON.stringify(pm.iterationData.toObject()), () => {});
pm.test(typeof data + Object.keys(data).length, () => {});
"#;
    let out = run_phase(input(Phase::Post, code, base_request(), Vars::default()));
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    let names: Vec<_> = out.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["true", "true", "{}", "object0"]);
}
