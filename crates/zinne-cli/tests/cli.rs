//! `zinne-cli run` end to end, against zinne-testserver.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_cli::{Io, run_cli};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// Temp collection `T` with environment `local` pointing at `base_url`,
/// which declares `apiKey` secret.
fn collection(base_url: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "collection.toml", "version = 1\nname = \"T\"\n");
    write(
        root,
        "environments/local.toml",
        &format!("secrets = [\"apiKey\"]\n\n[vars]\nbaseUrl = \"{base_url}\"\n"),
    );
    for (rel, text) in files {
        write(root, rel, text);
    }
    dir
}

const OK_ASSERT: &str = "\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 200\n";

fn req(name: &str, path: &str, extra: &str) -> String {
    format!("name = \"{name}\"\nurl = \"{{{{baseUrl}}}}{path}\"\n{extra}")
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

async fn cli(args: &[&str], env: &[(&str, &str)]) -> Ran {
    let env: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let getenv = move |name: &str| env.get(name).cloned();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut argv = vec!["zinne-cli".to_string()];
    argv.extend(args.iter().map(|s| s.to_string()));
    let code = run_cli(
        argv.into_iter().map(Into::into).collect(),
        Io {
            out: &mut out,
            err: &mut err,
            getenv: &getenv,
            color: false,
        },
        CancellationToken::new(),
    )
    .await;
    Ran {
        code,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn root(d: &tempfile::TempDir) -> &str {
    d.path().to_str().unwrap()
}

#[tokio::test]
async fn passing_run_exits_zero_and_writes_reports() {
    let srv = zinne_testserver::spawn().await;
    let d = collection(
        &srv.base_url,
        &[
            ("a.toml", &req("First", "/echo", OK_ASSERT)),
            ("users/b.toml", &req("Second", "/status/200", OK_ASSERT)),
        ],
    );
    let reports = tempfile::tempdir().unwrap();
    let junit = reports.path().join("r.xml");
    let json = reports.path().join("r.json");
    let r = cli(
        &[
            "run",
            root(&d),
            "--env",
            "local",
            "--reporter",
            "junit",
            "--out",
            junit.to_str().unwrap(),
            "--reporter",
            "json",
            "--out",
            json.to_str().unwrap(),
        ],
        &[],
    )
    .await;
    assert_eq!(r.code, 0, "out: {}\nerr: {}", r.out, r.err);
    assert!(r.out.contains("First"), "{}", r.out);
    assert!(r.out.contains("2 steps, 2 passed, 0 failed"), "{}", r.out);

    let xml = fs::read_to_string(&junit).unwrap();
    assert!(xml.starts_with("<?xml"), "{xml}");
    assert!(xml.contains("tests=\"2\""), "{xml}");
    assert!(xml.contains("failures=\"0\""), "{xml}");
    assert!(xml.contains("name=\"Second\""), "{xml}");
    assert!(xml.contains("classname=\"users\""), "{xml}");

    let v: Value = serde_json::from_str(&fs::read_to_string(&json).unwrap()).unwrap();
    assert_eq!(v["result"], "passed");
    assert_eq!(v["env"], "local");
    assert_eq!(v["totals"]["steps"], 2);
    assert_eq!(v["totals"]["passed"], 2);
    assert_eq!(v["steps"][1]["path"], "users/b.toml");
    assert_eq!(v["steps"][1]["status"], 200);
    assert_eq!(v["steps"][1]["asserts"][0]["op"], "eq");
}

#[tokio::test]
async fn failing_assert_exits_one_with_details() {
    let srv = zinne_testserver::spawn().await;
    let failing = "\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 201\n";
    let d = collection(
        &srv.base_url,
        &[
            ("a.toml", &req("Create", "/echo", failing)),
            ("b.toml", &req("After", "/echo", OK_ASSERT)),
        ],
    );
    let reports = tempfile::tempdir().unwrap();
    let junit = reports.path().join("r.xml");
    let r = cli(
        &[
            "run",
            root(&d),
            "-e",
            "local",
            "--reporter",
            "junit",
            "--out",
            junit.to_str().unwrap(),
        ],
        &[],
    )
    .await;
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(
        r.out
            .contains("assert: expected res.status eq 201, got 200"),
        "{}",
        r.out
    );
    assert!(r.out.contains("2 steps, 1 passed, 1 failed"), "{}", r.out);
    let xml = fs::read_to_string(&junit).unwrap();
    assert!(xml.contains("failures=\"1\""), "{xml}");
    assert!(xml.contains("<failure message="), "{xml}");
}

#[tokio::test]
async fn bail_stops_at_the_first_failure() {
    let srv = zinne_testserver::spawn().await;
    let failing = "\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 201\n";
    let d = collection(
        &srv.base_url,
        &[
            ("a.toml", &req("Create", "/echo", failing)),
            ("b.toml", &req("After", "/echo", OK_ASSERT)),
        ],
    );
    let r = cli(&["run", root(&d), "-e", "local", "--bail"], &[]).await;
    assert_eq!(r.code, 1);
    assert!(!r.out.contains("After"), "{}", r.out);
}

#[tokio::test]
async fn secret_from_env_var_is_used_and_masked() {
    let srv = zinne_testserver::spawn().await;
    // The echo answers with the headers it got; the script leaks the
    // secret into a failing test's name and the console.
    let post = r#"
[headers]
x-api-key = "{{apiKey}}"

[script]
post = '''
const got = pm.response.json().headers["x-api-key"];
console.log("key is " + got);
pm.test("key " + got + " is wrong", () => { throw new Error("saw " + got); });
'''
"#;
    let d = collection(&srv.base_url, &[("a.toml", &req("Leak", "/echo", post))]);
    let reports = tempfile::tempdir().unwrap();
    let json = reports.path().join("r.json");
    let junit = reports.path().join("r.xml");
    let r = cli(
        &[
            "run",
            root(&d),
            "--env",
            "local",
            "--secret",
            "apiKey",
            "--verbose",
            "--reporter",
            "json",
            "--out",
            json.to_str().unwrap(),
            "--reporter",
            "junit",
            "--out",
            junit.to_str().unwrap(),
        ],
        &[("apiKey", "super-secret-value")],
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    let json = fs::read_to_string(&json).unwrap();
    let xml = fs::read_to_string(&junit).unwrap();
    for text in [&r.out, &r.err, &json, &xml] {
        assert!(!text.contains("super-secret-value"), "leaked: {text}");
    }
    // The secret did reach the server: the test name says so, masked.
    assert!(r.out.contains("key is"), "{}", r.out);
}

#[tokio::test]
async fn secret_literal_value_and_var_override() {
    let srv = zinne_testserver::spawn().await;
    let extra = r#"
[headers]
x-api-key = "{{apiKey}}"

[[assert]]
expr = "res.body.headers.x-api-key"
op = "eq"
value = "lit-secret"

[[assert]]
expr = "res.body.path"
op = "eq"
value = "/echo"
"#;
    let d = collection(&srv.base_url, &[("a.toml", &req("A", "{{route}}", extra))]);
    let r = cli(
        &[
            "run",
            root(&d),
            "-e",
            "local",
            "--secret",
            "apiKey=lit-secret",
            "--var",
            "route=/echo",
        ],
        &[],
    )
    .await;
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
}

#[tokio::test]
async fn missing_secret_env_var_is_a_usage_error() {
    let d = collection("http://127.0.0.1:1", &[("a.toml", &req("A", "/echo", ""))]);
    let r = cli(&["run", root(&d), "-e", "local", "--secret", "apiKey"], &[]).await;
    assert_eq!(r.code, 2);
    assert!(r.err.contains("apiKey"), "{}", r.err);
}

#[tokio::test]
async fn unknown_environment_lists_the_known_ones() {
    let d = collection("http://127.0.0.1:1", &[("a.toml", &req("A", "/echo", ""))]);
    let r = cli(&["run", root(&d), "--env", "prod"], &[]).await;
    assert_eq!(r.code, 2);
    assert!(r.err.contains("prod"), "{}", r.err);
    assert!(r.err.contains("local"), "{}", r.err);
}

#[tokio::test]
async fn unknown_folder_and_missing_collection_are_usage_errors() {
    let d = collection("http://127.0.0.1:1", &[("a.toml", &req("A", "/echo", ""))]);
    let r = cli(&["run", root(&d), "--folder", "nope"], &[]).await;
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.err.contains("nope"), "{}", r.err);

    let empty = tempfile::tempdir().unwrap();
    let r = cli(&["run", root(&empty)], &[]).await;
    assert_eq!(r.code, 2, "{}", r.err);
}

#[tokio::test]
async fn folder_runs_only_its_requests() {
    let srv = zinne_testserver::spawn().await;
    let d = collection(
        &srv.base_url,
        &[
            ("a.toml", &req("Outside", "/echo", "")),
            ("users/b.toml", &req("Inside", "/echo", "")),
        ],
    );
    let r = cli(&["run", root(&d), "-e", "local", "--folder", "users"], &[]).await;
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert!(r.out.contains("Inside"));
    assert!(!r.out.contains("Outside"));
}

#[tokio::test]
async fn broken_request_file_fails_the_run() {
    let srv = zinne_testserver::spawn().await;
    let d = collection(
        &srv.base_url,
        &[
            ("a.toml", &req("Good", "/echo", "")),
            ("broken.toml", "name = = oops"),
        ],
    );
    let reports = tempfile::tempdir().unwrap();
    let junit = reports.path().join("r.xml");
    let r = cli(
        &[
            "run",
            root(&d),
            "-e",
            "local",
            "--reporter",
            "junit",
            "--out",
            junit.to_str().unwrap(),
        ],
        &[],
    )
    .await;
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains("broken.toml"), "{}", r.out);
    let xml = fs::read_to_string(&junit).unwrap();
    assert!(xml.contains("<error"), "{xml}");
    assert!(xml.contains("errors=\"1\""), "{xml}");
}

#[tokio::test]
async fn data_file_drives_iterations() {
    let srv = zinne_testserver::spawn().await;
    let extra = "\n[[assert]]\nexpr = \"res.body.query\"\nop = \"eq\"\nvalue = \"id={{id}}\"\n";
    let d = collection(
        &srv.base_url,
        &[("a.toml", &req("Get", "/echo?id={{id}}", extra))],
    );
    write(d.path(), "data.csv", "id\n1\n2\n3\n");
    let reports = tempfile::tempdir().unwrap();
    let json = reports.path().join("r.json");
    let r = cli(
        &[
            "run",
            root(&d),
            "-e",
            "local",
            "--data",
            d.path().join("data.csv").to_str().unwrap(),
            "--reporter",
            "json",
            "--out",
            json.to_str().unwrap(),
        ],
        &[],
    )
    .await;
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert!(r.out.contains("Iteration 3/3"), "{}", r.out);
    let v: Value = serde_json::from_str(&fs::read_to_string(&json).unwrap()).unwrap();
    assert_eq!(v["iterations"], 3);
    assert_eq!(v["steps"].as_array().unwrap().len(), 3);
    assert_eq!(v["steps"][2]["iteration"], 3);
}

#[tokio::test]
async fn reporter_without_out_is_a_usage_error() {
    let d = collection("http://127.0.0.1:1", &[("a.toml", &req("A", "/echo", ""))]);
    let r = cli(&["run", root(&d), "--reporter", "junit"], &[]).await;
    assert_eq!(r.code, 2, "{}", r.err);
}

#[tokio::test]
async fn connection_error_fails_the_step() {
    // Port 1 refuses connections.
    let d = collection(
        "http://127.0.0.1:1",
        &[("a.toml", &req("Down", "/echo", ""))],
    );
    let r = cli(&["run", root(&d), "-e", "local", "--timeout", "2000"], &[]).await;
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains("Down"), "{}", r.out);
}

#[tokio::test]
async fn cancelled_run_exits_130() {
    let srv = zinne_testserver::spawn().await;
    let d = collection(&srv.base_url, &[("a.toml", &req("Slow", "/slow/5000", ""))]);
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        token.cancel();
    });
    let getenv = |_: &str| None;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let argv = ["zinne-cli", "run", root(&d), "-e", "local"];
    let code = run_cli(
        argv.iter().map(Into::into).collect(),
        Io {
            out: &mut out,
            err: &mut err,
            getenv: &getenv,
            color: false,
        },
        cancel,
    )
    .await;
    assert_eq!(code, 130);
}
