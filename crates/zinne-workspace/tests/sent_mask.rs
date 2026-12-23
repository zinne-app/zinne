mod common;

use std::fs;

use tempfile::TempDir;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::model::{ApiKeyLocation, Auth, Body, GraphQl, KeyValue, Request};
use zinne_core::runtime::RuntimeVars;
use zinne_workspace::sent_mask::{MASK, SentMask};

fn kv(name: &str, value: &str) -> KeyValue {
    KeyValue {
        name: name.to_string(),
        value: value.to_string(),
        enabled: true,
    }
}

/// The sample collection with more secrets: a short `pin`, an `apikey` that
/// needs URL-encoding, and a plain `wrapped` variable holding `{{password}}`.
fn collection() -> (TempDir, Collection) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    fs::write(
        dir.path().join(".local/secrets/local.toml"),
        "[vars]\npassword = \"hunter2\"\npin = \"ab\"\napikey = \"s3 cr+t\"\nbslash = \"p\\\\w\"\n",
    )
    .unwrap();
    let env = dir.path().join("environments/local.toml");
    let text = fs::read_to_string(&env)
        .unwrap()
        .replace(
            r#"secrets = ["password"]"#,
            r#"secrets = ["password", "bslash", "pin", "apikey"]"#,
        )
        .replace("[vars]\n", "[vars]\nwrapped = \"{{password}}\"\n");
    fs::write(&env, text).unwrap();
    let c = Collection::load(dir.path()).unwrap();
    (dir, c)
}

#[test]
fn mask_covers_secret_values_and_secret_headers() {
    let (_dir, c) = collection();
    let request = Request {
        url: "{{baseUrl}}/p/{{password}}".to_string(),
        headers: vec![
            kv("X-Pass", "{{wrapped}}"),
            kv("X-Pin", "{{pin}}"),
            kv("X-Mail", "{{email}}"),
        ],
        auth: Auth::ApiKey {
            key: "key".to_string(),
            value: "{{apikey}}".to_string(),
            location: ApiKeyLocation::Query,
        },
        ..Request::default()
    };
    let runtime = RuntimeVars::default();
    let at = RelPath::from("users/x.toml");
    let mask = SentMask::compute(&c, &at, &request, Some("local"), &runtime, None);

    // Values, in the URL as sent (path and form-encoded query).
    assert_eq!(
        mask.text("http://h/p/hunter2?key=s3+cr%2Bt"),
        format!("http://h/p/{MASK}?key={MASK}")
    );
    assert_eq!(mask.text("/a/s3%20cr%2Bt"), format!("/a/{MASK}"));
    // A short secret is not masked by value, but its header still is.
    assert_eq!(mask.text("ab cab"), "ab cab");
    assert_eq!(mask.header_value("x-pin", "ab"), MASK);
    // Through a plain variable holding a secret.
    assert_eq!(mask.header_value("X-PASS", "hunter2"), MASK);
    assert_eq!(
        mask.header_value("X-Mail", "dev@example.com"),
        "dev@example.com"
    );
    // A query API key is masked by value, not by header name.
    assert_eq!(mask.header_value("key", "x"), "x");

    // Bearer/Basic auth from a secret mask Authorization by name.
    let basic = Request {
        url: "{{baseUrl}}/".to_string(),
        auth: Auth::Basic {
            username: "{{email}}".to_string(),
            password: "{{password}}".to_string(),
        },
        ..Request::default()
    };
    let mask = SentMask::compute(&c, &at, &basic, Some("local"), &runtime, None);
    assert_eq!(
        mask.header_value("Authorization", "Basic ZGV2Omh1bnRlcjI="),
        MASK
    );

    // Without the secret environment, nothing is secret.
    let mask = SentMask::compute(&c, &at, &request, Some("staging"), &runtime, None);
    assert!(mask.is_empty());
}

#[test]
fn runtime_value_of_a_secret_name_is_masked() {
    let (dir, _) = collection();
    let env = dir.path().join("environments/local.toml");
    let text = fs::read_to_string(&env)
        .unwrap()
        .replace(r#""apikey"]"#, r#""apikey", "token"]"#);
    fs::write(&env, text).unwrap();
    let c = Collection::load(dir.path()).unwrap();
    // Captured values outrank the secrets file, and `token` has no value there.
    let mut runtime = RuntimeVars::default();
    runtime.set_env("local", "password", "captured-pw".into());
    runtime.set_env("local", "token", "captured-token".into());
    let request = Request {
        url: "{{baseUrl}}/p/{{password}}".to_string(),
        headers: vec![kv("X-Token", "{{token}}")],
        auth: Auth::Bearer {
            token: "{{token}}".to_string(),
        },
        ..Request::default()
    };
    let at = RelPath::from("users/x.toml");
    let mask = SentMask::compute(&c, &at, &request, Some("local"), &runtime, None);
    assert_eq!(mask.text("/p/captured-pw"), format!("/p/{MASK}"));
    assert_eq!(mask.text("t=captured-token"), format!("t={MASK}"));
    assert_eq!(mask.header_value("x-token", "captured-token"), MASK);
    assert_eq!(
        mask.header_value("Authorization", "Bearer captured-token"),
        MASK
    );
}

#[test]
fn secret_path_param_is_masked_in_the_sent_url() {
    let (_dir, c) = collection();
    let mut request = Request {
        url: "{{baseUrl}}/u/:id".to_string(),
        ..Request::default()
    };
    request.path_params = vec![kv("id", "{{apikey}}")];
    let runtime = RuntimeVars::default();
    let at = RelPath::from("users/x.toml");
    let mask = SentMask::compute(&c, &at, &request, Some("local"), &runtime, None);
    // `s3 cr+t` as one encoded path segment.
    let shown = mask.text("http://h/u/s3%20cr+t");
    assert_eq!(shown, format!("http://h/u/{MASK}"));
}

#[test]
fn secret_with_backslash_path_param_is_masked() {
    let (_dir, c) = collection();
    let mut request = Request {
        url: "{{baseUrl}}/u/:id".to_string(),
        ..Request::default()
    };
    request.path_params = vec![kv("id", "{{bslash}}")];
    let runtime = RuntimeVars::default();
    let at = RelPath::from("users/x.toml");
    let mask = SentMask::compute(&c, &at, &request, Some("local"), &runtime, None);
    // `p\w` as one encoded path segment.
    let shown = mask.text("http://h/u/p%5Cw");
    assert_eq!(shown, format!("http://h/u/{MASK}"));
}

#[test]
fn with_values_adds_script_secrets_and_their_encodings() {
    let mask = SentMask::default().with_values(&["s3 cr+t".to_string(), "ab".to_string()]);
    assert_eq!(mask.text("q=s3+cr%2Bt"), format!("q={MASK}"));
    assert_eq!(mask.text("/u/s3%20cr%2Bt"), format!("/u/{MASK}"));
    assert_eq!(mask.text("raw s3 cr+t"), format!("raw {MASK}"));
    // Too short to mask by value.
    assert_eq!(mask.text("ab"), "ab");
    // Headers keep their by-name masking.
    assert_eq!(mask.header_value("X", "plain"), "plain");
}

/// I2: the forms a script prints a secret in: JSON-escaped (console objects)
/// and expect.js's `quote()` (`'` and `\` escaped, `"` not, cut at 120).
#[test]
fn with_values_adds_printed_forms() {
    let odd = "a\"b\\c'd\te".to_string();
    let long: String = (0..300)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let quoted_long = format!("{}…", &long[..120]);
    let mask = SentMask::default().with_values(&[odd, long]);
    // console.log({p: secret}) → JSON.stringify.
    assert_eq!(
        mask.text(r#"{"p":"a\"b\\c'd\te"}"#),
        format!(r#"{{"p":"{MASK}"}}"#)
    );
    // A failing pm.expect → quote().
    assert_eq!(
        mask.text(r#"expected 'a"b\\c\'d\te' to be a number"#),
        format!("expected '{MASK}' to be a number")
    );
    assert_eq!(
        mask.text(&format!("expected '{quoted_long}' to be a number")),
        format!("expected '{MASK}' to be a number")
    );
}

/// expect.js cuts at 120 UTF-16 units; a cut inside a surrogate pair leaves a
/// lone surrogate, which JSON.stringify writes as `\udXXX`.
#[test]
fn quote_cut_counts_utf16_units() {
    // 119 ASCII chars, then 😀 (two units), then more.
    let secret = format!("{}😀tail", "x".repeat(119));
    let mask = SentMask::default().with_values(std::slice::from_ref(&secret));
    let shown = format!("'{}\\ud83d…'", "x".repeat(119));
    assert_eq!(mask.text(&shown), format!("'{MASK}'"));
    let wide = "é".repeat(130);
    let mask = SentMask::default().with_values(std::slice::from_ref(&wide));
    let shown = format!("'{}…'", "é".repeat(120));
    assert_eq!(mask.text(&shown), format!("'{MASK}'"));
}

#[test]
fn json_slash_escaped_form_is_masked() {
    // PHP's json_encode writes `/` as `\/`.
    let mask = SentMask::default().with_values(&["a/b/SECRET".to_string()]);
    let echoed = r#"{"k":"a\/b\/SECRET"}"#;
    assert_eq!(mask.text(echoed), format!(r#"{{"k":"{MASK}"}}"#));
}

/// Two secrets that overlap in the text are both masked whole: masking the
/// longer one first must not leave the start of the shorter one behind.
#[test]
fn overlapping_secrets_leave_no_fragment() {
    let mask = SentMask::default().with_values(&[
        "PREFIX-SECRET-1".to_string(),
        "SECRET-1-TAIL-LONGER".to_string(),
    ]);
    let out = mask.text("a PREFIX-SECRET-1-TAIL-LONGER b");
    assert_eq!(out, format!("a {MASK} b"));
}

/// A secret that overlaps itself (`aaa` in `aaaa`) is masked over the whole
/// run, not left with a trailing piece.
#[test]
fn self_overlapping_secret_masks_the_whole_run() {
    let mask = SentMask::default().with_values(&["aaa".to_string()]);
    assert_eq!(mask.text("x aaaa y"), format!("x {MASK} y"));
}

#[test]
fn redacted_equals_mask() {
    assert_eq!(zinne_runner::REDACTED, MASK);
}

#[test]
fn secrets_in_every_graphql_field_are_masked() {
    let (_dir, c) = collection();
    let field = |n: usize| {
        let at = |i: usize| if i == n { "{{password}}" } else { "" }.to_string();
        GraphQl {
            query: at(0),
            variables: at(1),
            operation: at(2),
            connection: String::new(),
        }
    };
    for n in 0..3 {
        let request = Request {
            body: Body::GraphQl(Box::new(field(n))),
            ..Request::default()
        };
        let mask = SentMask::compute(
            &c,
            &RelPath::from("users/x.toml"),
            &request,
            Some("local"),
            &RuntimeVars::default(),
            None,
        );
        assert_eq!(mask.text("a hunter2 b"), format!("a {MASK} b"), "field {n}");
    }
}

#[test]
fn digest_and_aws_signature_are_masked() {
    let (_dir, c) = collection();
    let at = RelPath::from("users/x.toml");
    let runtime = RuntimeVars::default();
    let mask = |auth: Auth| {
        let r = Request {
            auth,
            ..Request::default()
        };
        SentMask::compute(&c, &at, &r, Some("local"), &runtime, None)
    };
    let digest = mask(Auth::Digest {
        username: "me".into(),
        password: "{{password}}".into(),
    });
    assert_eq!(digest.header_value("Authorization", "Digest x"), MASK);

    let aws = mask(Auth::AwsSigV4(zinne_core::model::AwsSigV4 {
        access_key: "{{password}}".into(),
        session_token: "{{password}}".into(),
        ..Default::default()
    }));
    assert_eq!(aws.header_value("X-Amz-Security-Token", "anything"), MASK);
    assert_eq!(
        aws.header_value("Authorization", "AWS4 Credential=hunter2/20260101/r/s"),
        format!("AWS4 Credential={MASK}/20260101/r/s")
    );
}
