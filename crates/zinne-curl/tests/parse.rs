use std::path::PathBuf;

use zinne_core::model::*;
use zinne_curl::{CurlError, CurlNotice, looks_like_curl, parse_curl};

fn kv(n: &str, v: &str) -> KeyValue {
    KeyValue {
        name: n.into(),
        value: v.into(),
        enabled: true,
    }
}

fn fixture(name: &str) -> String {
    let p = format!(
        "{}/tests/fixtures/commands/{name}.txt",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(p).unwrap()
}

struct Case {
    file: &'static str,
    method: Method,
    url: &'static str,
    params: Vec<KeyValue>,
    headers: Vec<KeyValue>,
    auth: Auth,
    body: Body,
    settings: RequestSettings,
    notices: Vec<CurlNotice>,
}

fn base(file: &'static str, method: Method, url: &'static str) -> Case {
    Case {
        file,
        method,
        url,
        params: vec![],
        headers: vec![],
        auth: Auth::Inherit,
        body: Body::None,
        settings: RequestSettings::default(),
        notices: vec![],
    }
}

#[test]
fn real_world_commands() {
    let mut cases = Vec::new();
    cases.push(Case {
        params: vec![kv("limit", "10")],
        headers: vec![
            kv("accept", "application/json"),
            kv("user-agent", "Mozilla/5.0 (Macintosh)"),
            kv("Accept-Encoding", "gzip, deflate"),
        ],
        ..base(
            "chrome_bash_get",
            Method::Get,
            "https://api.example.com/v1/items",
        )
    });
    cases.push(Case {
        headers: vec![kv("content-type", "application/json")],
        body: Body::Json("{\"a\":\"it's\"}".into()),
        ..base(
            "chrome_bash_post_json",
            Method::Post,
            "https://api.example.com/v1/items",
        )
    });
    cases.push(Case {
        headers: vec![
            kv("User-Agent", "Mozilla/5.0"),
            kv("Accept-Encoding", "gzip, deflate, br, zstd"),
            kv("Content-Type", "application/x-www-form-urlencoded"),
        ],
        body: Body::FormUrlEncoded(vec![kv("a", "1"), kv("b", "two words")]),
        notices: vec![CurlNotice::UndecodableEncoding(
            "gzip, deflate, br, zstd".into(),
        )],
        ..base(
            "firefox_post_form",
            Method::Post,
            "https://example.com/form",
        )
    });
    cases.push(Case {
        headers: vec![kv("Accept", "*/*")],
        ..base("safari_get", Method::Get, "https://example.com/path")
    });
    cases.push(Case {
        headers: vec![
            kv("accept", "application/json"),
            kv("content-type", "application/json"),
            kv("Accept-Encoding", "gzip, deflate"),
        ],
        body: Body::Json("{\"a\":1}".into()),
        ..base(
            "chrome_cmd_windows",
            Method::Post,
            "https://api.example.com/v1/items",
        )
    });
    cases.push(Case {
        auth: Auth::Basic {
            username: "sk_test_123".into(),
            password: "".into(),
        },
        body: Body::FormUrlEncoded(vec![
            kv("amount", "2000"),
            kv("currency", "usd"),
            kv("source", "tok_visa"),
        ]),
        ..base(
            "stripe_docs",
            Method::Post,
            "https://api.stripe.com/v1/charges",
        )
    });
    cases.push(Case {
        headers: vec![
            kv("Accept", "application/vnd.github+json"),
            kv("X-GitHub-Api-Version", "2022-11-28"),
        ],
        auth: Auth::Bearer {
            token: "<YOUR-TOKEN>".into(),
        },
        settings: RequestSettings {
            follow_redirects: Some(true),
            ..Default::default()
        },
        ..base(
            "github_docs",
            Method::Get,
            "https://api.github.com/repos/OWNER/REPO/issues",
        )
    });
    cases.push(Case {
        body: Body::Multipart(vec![
            Part {
                name: "meta".into(),
                value: PartValue::Text("{\"a\":1}".into()),
                enabled: true,
            },
            Part {
                name: "file".into(),
                value: PartValue::File(PathBuf::from("./pic.png")),
                enabled: true,
            },
        ]),
        notices: vec![CurlNotice::Unsupported {
            flag: "-F".into(),
            reason: "type=/filename= suffix dropped".into(),
        }],
        ..base(
            "multipart_upload",
            Method::Post,
            "https://example.com/upload",
        )
    });
    cases.push(Case {
        params: vec![kv("q", "a b"), kv("n", "1")],
        ..base("get_with_query", Method::Get, "https://x/s")
    });
    cases.push(Case {
        notices: vec![
            CurlNotice::IgnoredFlag("--http2".into()),
            CurlNotice::IgnoredFlag("--tlsv1.2".into()),
            CurlNotice::IgnoredFlag("--foo".into()),
            CurlNotice::ExtraArgument("extra".into()),
        ],
        ..base("unknown_flags", Method::Get, "https://x")
    });
    cases.push(Case {
        headers: vec![kv("X", "1")],
        notices: vec![CurlNotice::IgnoredTrailing("| jq .".into())],
        ..base("piped", Method::Get, "https://x/a")
    });

    for c in cases {
        let got = parse_curl(&fixture(c.file)).unwrap_or_else(|e| panic!("{}: {e}", c.file));
        let r = &got.request;
        assert_eq!(r.name, "", "{}", c.file);
        assert_eq!(r.method, c.method, "{} method", c.file);
        assert_eq!(r.url, c.url, "{} url", c.file);
        assert_eq!(r.params, c.params, "{} params", c.file);
        assert_eq!(r.headers, c.headers, "{} headers", c.file);
        assert_eq!(r.auth, c.auth, "{} auth", c.file);
        assert_eq!(r.body, c.body, "{} body", c.file);
        assert_eq!(r.settings, c.settings, "{} settings", c.file);
        assert_eq!(got.notices, c.notices, "{} notices", c.file);
    }
}

fn parse(s: &str) -> zinne_curl::CurlImport {
    parse_curl(s).unwrap()
}

#[test]
fn minus_g_moves_data_to_query() {
    let r = parse("curl -G https://x/s?a=1 -d b=2 --data-urlencode 'c=x y'").request;
    assert_eq!(r.method, Method::Get);
    assert_eq!(r.url, "https://x/s");
    assert_eq!(r.params, vec![kv("a", "1"), kv("b", "2"), kv("c", "x y")]);
    assert_eq!(r.body, Body::None);
}

#[test]
fn head_flag() {
    assert_eq!(parse("curl -I https://x").request.method, Method::Head);
    assert_eq!(
        parse("curl -X PUT -I https://x").request.method,
        Method::Put
    );
}

#[test]
fn insecure_and_location() {
    let r = parse("curl -skL -m 2.5 https://x").request;
    assert_eq!(
        r.settings,
        RequestSettings {
            timeout_ms: Some(2500),
            follow_redirects: Some(true),
            skip_tls_verify: Some(true)
        }
    );
    assert_eq!(parse("curl https://x").request.settings, Default::default());
}

#[test]
fn not_curl_and_no_url_errors() {
    assert_eq!(parse_curl("wget https://x"), Err(CurlError::NotCurl));
    assert_eq!(parse_curl(""), Err(CurlError::NotCurl));
    assert_eq!(parse_curl("curl -s"), Err(CurlError::NoUrl));
    assert_eq!(
        parse_curl("curl https://x -H"),
        Err(CurlError::MissingValue("-H".into()))
    );
    assert!(parse_curl("/usr/bin/curl https://x").is_ok());
    assert!(parse_curl("curl.exe https://x").is_ok());
    assert!(looks_like_curl("  curl https://x"));
    assert!(looks_like_curl("curl"));
    assert!(!looks_like_curl("curlish https://x"));
}

#[test]
fn json_flag_adds_headers() {
    let r = parse("curl --json '{\"a\":1}' https://x").request;
    assert_eq!(r.method, Method::Post);
    assert_eq!(r.body, Body::Json("{\"a\":1}".into()));
    assert_eq!(
        r.headers,
        vec![
            kv("Content-Type", "application/json"),
            kv("Accept", "application/json")
        ]
    );
}

#[test]
fn short_option_forms() {
    let r = parse("curl -XPOST -H'X-A: y' -sSL https://x").request;
    assert_eq!(r.method, Method::Post);
    assert_eq!(r.headers, vec![kv("X-A", "y")]);
    let r = parse("curl -X POST https://x").request;
    assert_eq!(r.method, Method::Post);
}

#[test]
fn data_variants() {
    let b = |s: &str| parse(s).request.body;
    assert_eq!(
        b("curl -d @./f.json https://x"),
        Body::File("./f.json".into())
    );
    let got = parse("curl -d @./f.json https://x");
    assert!(matches!(&got.notices[..], [CurlNotice::Unsupported { flag, .. }] if flag == "-d"));
    assert_eq!(
        b("curl --data-binary @./f https://x"),
        Body::File("./f".into())
    );
    assert_eq!(b("curl --data-raw @x https://x"), Body::Text("@x".into()));
    assert_eq!(
        b("curl -d a=1 -d b=2 https://x"),
        Body::FormUrlEncoded(vec![kv("a", "1"), kv("b", "2")])
    );
    // R17: bare JSON scalars stay text; text gets an explicit content type.
    let r = parse("curl -d '\"s\"' https://x").request;
    assert_eq!(r.body, Body::Text("\"s\"".into()));
    assert_eq!(
        r.headers,
        vec![kv("Content-Type", "application/x-www-form-urlencoded")]
    );
    assert_eq!(
        b("curl -d '{\"a\":1}' https://x"),
        Body::Json("{\"a\":1}".into())
    );
    assert_eq!(b("curl -d '<a/>' https://x"), Body::Xml("<a/>".into()));
    assert_eq!(
        b("curl -H 'Content-Type: text/xml' -d hi https://x"),
        Body::Xml("hi".into())
    );
    // urlencode forms
    assert_eq!(
        b("curl --data-urlencode 'a b' --data-urlencode =c\\&d --data-urlencode n=x\\ y https://x"),
        Body::Text("a%20b&c%26d&n=x%20y".into())
    );
}

#[test]
fn credentials_cookies_shortcuts() {
    let got = parse("curl -u bob https://x -b 'a=1; b=2' -A UA -e http://r -b jar.txt");
    let r = got.request;
    assert_eq!(
        r.auth,
        Auth::Basic {
            username: "bob".into(),
            password: "".into()
        }
    );
    assert_eq!(
        r.headers,
        vec![
            kv("Cookie", "a=1; b=2"),
            kv("User-Agent", "UA"),
            kv("Referer", "http://r")
        ]
    );
    assert_eq!(got.notices.len(), 2);
}

#[test]
fn header_edge_cases() {
    let got = parse("curl -H 'X-E;' -H 'Gone:' -H @f -H 'A:  b' https://x");
    assert_eq!(got.request.headers, vec![kv("X-E", ""), kv("A", "b")]);
    assert_eq!(got.notices.len(), 2);
}

#[test]
fn templated_url_untouched() {
    let r = parse("curl '{{baseUrl}}/users?x={{y}}#f'").request;
    assert_eq!(r.url, "{{baseUrl}}/users");
    assert_eq!(r.params, vec![kv("x", "{{y}}")]);
}

#[test]
fn value_flags_consume_and_unknown_before_url() {
    let got = parse("curl --retry 3 --foo https://x");
    assert_eq!(got.request.url, "https://x");
    assert_eq!(got.notices.len(), 2);
    assert!(parse("curl -o out.txt -s https://x").notices.is_empty());
}

#[test]
fn notice_display() {
    assert_eq!(
        CurlNotice::IgnoredFlag("--http2".into()).to_string(),
        "Ignored --http2"
    );
    assert_eq!(
        CurlNotice::ReplacedBaseUrl {
            from: "https://api.example.com".into()
        }
        .to_string(),
        "Replaced https://api.example.com with {{baseUrl}}"
    );
}

#[test]
fn non_ascii_authorization_does_not_panic() {
    let r = parse("curl -H 'Authorization: Токен abc' https://x").request;
    assert_eq!(r.auth, Auth::Inherit);
    assert_eq!(r.headers, vec![kv("Authorization", "Токен abc")]);
    let r = parse("curl -H 'Authorization: bearer tok' https://x").request;
    assert_eq!(
        r.auth,
        Auth::Bearer {
            token: "tok".into()
        }
    );
}

#[test]
fn form_shape_guards_body_type() {
    let b = |s: &str| parse(s).request.body;
    assert_eq!(
        b("curl -d '<user id=\"1\"><n>a+b</n></user>' https://x"),
        Body::Xml("<user id=\"1\"><n>a+b</n></user>".into())
    );
    assert_eq!(
        b("curl -d 'SELECT * FROM t WHERE a=1' https://x"),
        Body::Text("SELECT * FROM t WHERE a=1".into())
    );
    let r = parse("curl -H 'Content-Type: application/x-www-form-urlencoded' -d hello https://x")
        .request;
    assert_eq!(r.body, Body::Text("hello".into()));
    assert_eq!(
        r.headers,
        vec![kv("Content-Type", "application/x-www-form-urlencoded")]
    );
}

#[test]
fn dump_header_consumes_value_and_json_concatenates() {
    let got = parse("curl -D - https://x");
    assert_eq!(got.request.url, "https://x");
    assert!(got.notices.is_empty());
    assert!(
        parse("curl --trace t --trace-ascii u --stderr e https://x")
            .notices
            .is_empty()
    );
    let r = parse("curl --json '{\"a\":' --json '1}' https://x").request;
    assert_eq!(r.body, Body::Json("{\"a\":1}".into()));
}

#[test]
fn curl_exe_and_shell_prompt_accepted() {
    assert!(looks_like_curl("curl.exe https://x"));
    assert!(looks_like_curl("$ curl https://x"));
    assert!(looks_like_curl("  $  curl.exe\nhttps://x"));
    assert!(!looks_like_curl("$curl https://x"));
    assert!(!looks_like_curl("$ wget https://x"));
    assert!(!looks_like_curl("$ $ curl https://x"));
    assert_eq!(
        parse("$ curl -X POST https://x/a").request,
        parse("curl -X POST https://x/a").request
    );
    assert_eq!(
        parse("  $ curl.exe https://x").request,
        parse("curl https://x").request
    );
    assert_eq!(parse_curl("$ $ curl https://x"), Err(CurlError::NotCurl));
}

#[test]
fn digest_and_aws_signature() {
    let auth = |cmd: &str| {
        let got = parse(cmd);
        assert!(got.notices.is_empty(), "{cmd}: {:?}", got.notices);
        (got.request.auth, got.request.headers)
    };
    let digest = Auth::Digest {
        username: "a".into(),
        password: "b".into(),
    };
    assert_eq!(auth("curl --digest -u a:b https://x").0, digest);
    assert_eq!(auth("curl -u a:b https://x --digest").0, digest);
    assert!(matches!(
        auth("curl --digest --basic -u a:b https://x").0,
        Auth::Basic { .. }
    ));
    assert_eq!(auth("curl --digest https://x").0, Auth::Inherit);

    let aws = |region: &str, service: &str, token: &str| {
        Auth::AwsSigV4(AwsSigV4 {
            access_key: "AK".into(),
            secret_key: "s:k".into(),
            session_token: token.into(),
            region: region.into(),
            service: service.into(),
        })
    };
    let (got, headers) = auth(
        "curl --aws-sigv4 aws:amz:eu-west-1:s3 -u AK:s:k \
         -H 'x-amz-security-token: tok' -H 'A: b' https://x/y",
    );
    assert_eq!(got, aws("eu-west-1", "s3", "tok"));
    assert_eq!(headers, vec![kv("A", "b")]);
    // As curl does, the region and service come from the host.
    assert_eq!(
        auth("curl --aws-sigv4 aws:amz -u AK:s:k https://sqs.us-east-2.amazonaws.com/").0,
        aws("us-east-2", "sqs", "")
    );
    assert_eq!(
        auth("curl --aws-sigv4 aws:amz:r -u AK:s:k '{{baseUrl}}/a.b.c'").0,
        aws("r", "", "")
    );
}
