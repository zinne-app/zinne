use zinne_core::model::KeyValue;
use zinne_core::path_params::{
    encode_segment, path_param_names, path_param_refs, path_param_rows, substitute_path_params,
    sync_path_params,
};

fn kv(name: &str, value: &str) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled: true,
    }
}

#[test]
fn refs_table() {
    let cases: &[(&str, &[&str])] = &[
        ("{{baseUrl}}/users/:id", &["id"]),
        ("https://x/orgs/:org/repos/:repo", &["org", "repo"]),
        ("http://localhost:8080/:id", &["id"]),
        ("{{host}}:8080/:id", &["id"]),
        ("localhost:8080/a/:b", &["b"]),
        ("/files/:name.json", &["name"]),
        ("/v1/items/x:batchGet", &[]),
        ("/a/:1x", &[]),
        ("/a/:", &[]),
        ("/a/::id", &[]),
        ("/a/{{x:y}}/:id", &["id"]),
        ("/a?b=/:c#/:d", &[]),
        ("/a/:id?x=1", &["id"]),
        ("/a/:id/b/:id", &["id", "id"]),
        ("{{baseUrl}}", &[]),
        ("/é/:id", &["id"]),
        ("/a/é", &[]),
        ("/a/日本/:id", &["id"]),
        ("/users/:id?q=ü", &["id"]),
        ("{{h}}/ü?x=é", &[]),
        ("/a?u=http://x/:id", &[]),
        ("/a/{{x/:id", &[]),
        ("/:id", &["id"]),
    ];
    for (url, want) in cases {
        let got: Vec<_> = path_param_refs(url).into_iter().map(|r| r.name).collect();
        assert_eq!(got, *want, "{url}");
    }
}

#[test]
fn ref_range_covers_colon_and_name() {
    let r = &path_param_refs("/u/:id.json")[0];
    assert_eq!(&"/u/:id.json"[r.range.clone()], ":id");
}

#[test]
fn names_are_unique_in_order() {
    assert_eq!(path_param_names("/:b/:a/:b"), ["b", "a"]);
}

#[test]
fn rows_follow_the_url() {
    let list = [kv("b", "2"), kv("gone", "x"), kv("a", "1")];
    assert_eq!(
        path_param_rows("/:a/:b/:c", &list),
        [kv("a", "1"), kv("b", "2"), kv("c", "")]
    );
}

#[test]
fn sync_carries_a_rename_and_drops_removed() {
    let list = [kv("id", "42")];
    assert_eq!(
        sync_path_params("/u/:id", "/u/:userId", &list),
        [kv("userId", "42")]
    );
    assert_eq!(sync_path_params("/u/:id", "/u", &list), []);
    assert_eq!(
        sync_path_params("/u/:id", "/u/:id/p/:p", &list),
        [kv("id", "42"), kv("p", "")]
    );
    // Carry-over is positional: each new name takes the value of the gone name at its index.
    let two = [kv("a", "1"), kv("b", "2")];
    assert_eq!(
        sync_path_params("/:a/:b", "/:x/:b", &two),
        [kv("x", "1"), kv("b", "2")]
    );
    assert_eq!(
        sync_path_params("/:a/:b", "/:x/:y", &two),
        [kv("x", "1"), kv("y", "2")]
    );
}

#[test]
fn encode_segment_table() {
    for (raw, want) in [
        ("42", "42"),
        ("a/b", "a%2Fb"),
        ("a b", "a%20b"),
        ("50%", "50%25"),
        ("x?y#z", "x%3Fy%23z"),
        ("{{v}}", "%7B%7Bv%7D%7D"),
        ("é", "%C3%A9"),
        ("a:b@c", "a:b@c"),
        (r"a\b", "a%5Cb"),
    ] {
        assert_eq!(encode_segment(raw), want, "{raw}");
    }
}

#[test]
fn substitute_replaces_every_ref_only() {
    let out = substitute_path_params("http://h:8080/u/:id/p/:id.json?q=:id", |n| format!("<{n}>"));
    assert_eq!(out, "http://h:8080/u/%3Cid%3E/p/%3Cid%3E.json?q=:id");
}
