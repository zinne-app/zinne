use pretty_assertions::assert_eq;
use zinne_core::model::{
    Assert, AssertOp, Auth, Body, Capture, KeyValue, Method, Request, Scripts, Source,
};
use zinne_openapi::{Field, FieldOutcome, Pick, merge};

fn kv(n: &str, v: &str) -> KeyValue {
    KeyValue {
        name: n.into(),
        value: v.into(),
        enabled: true,
    }
}

fn off(n: &str, v: &str) -> KeyValue {
    KeyValue {
        enabled: false,
        ..kv(n, v)
    }
}

fn req() -> Request {
    Request {
        name: "List pets".into(),
        method: Method::Get,
        url: "{{baseUrl}}/pets".into(),
        params: vec![kv("page", "1"), kv("limit", "10")],
        headers: vec![kv("Accept", "application/json")],
        ..Default::default()
    }
}

fn mine(_: &Field) -> Pick {
    Pick::Mine
}
fn spec(_: &Field) -> Pick {
    Pick::Spec
}

fn outcome(m: &zinne_openapi::Merge, f: &Field) -> Option<FieldOutcome> {
    m.diffs.iter().find(|d| &d.field == f).map(|d| d.outcome)
}

#[test]
fn merge_table() {
    let base = req();

    // theirs-only: url, param value, body, auth, name
    let mut t = base.clone();
    t.url = "{{baseUrl}}/v2/pets".into();
    t.params[0].value = "2".into();
    t.body = Body::Json("{}".into());
    t.auth = Auth::Bearer {
        token: "{{token}}".into(),
    };
    t.name = "All pets".into();
    let m = merge(Some(&base), &base, &t, &mine);
    assert_eq!(m.merged.url, t.url);
    assert_eq!(m.merged.params[0].value, "2");
    assert_eq!(m.merged.body, t.body);
    assert_eq!(m.merged.auth, t.auth);
    assert_eq!(m.merged.name, "All pets");
    assert_eq!(m.diffs.len(), 5);
    assert!(
        m.diffs
            .iter()
            .all(|d| d.outcome == FieldOutcome::TakeTheirs)
    );

    // ours-only
    let mut o = base.clone();
    o.url = "http://x/pets".into();
    o.method = Method::Post;
    let m = merge(Some(&base), &o, &base, &spec);
    assert_eq!(m.merged.url, "http://x/pets");
    assert_eq!(m.merged.method, Method::Post);
    assert!(m.diffs.iter().all(|d| d.outcome == FieldOutcome::KeepOurs));
    assert_eq!(m.diffs.len(), 2);

    // both same: no diff
    let mut same = base.clone();
    same.url = "u".into();
    let m = merge(Some(&base), &same, &same, &mine);
    assert!(m.diffs.is_empty());
    assert_eq!(m.merged, same);

    // both different: conflict, Mine vs Spec
    let mut o = base.clone();
    o.url = "ours".into();
    let mut t = base.clone();
    t.url = "theirs".into();
    let m = merge(Some(&base), &o, &t, &mine);
    assert_eq!(m.merged.url, "ours");
    assert_eq!(outcome(&m, &Field::Url), Some(FieldOutcome::Conflict));
    let m = merge(Some(&base), &o, &t, &spec);
    assert_eq!(m.merged.url, "theirs");
    assert_eq!(outcome(&m, &Field::Url), Some(FieldOutcome::Conflict));

    // added by theirs: param and header, appended in theirs' order
    let mut t = base.clone();
    t.params.push(kv("sort", "asc"));
    t.headers.push(kv("X-Trace", "1"));
    let mut o = base.clone();
    o.params.push(kv("mine", "x"));
    let m = merge(Some(&base), &o, &t, &mine);
    let names: Vec<_> = m.merged.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["page", "limit", "mine", "sort"]);
    assert_eq!(m.merged.headers.len(), 2);
    assert_eq!(
        outcome(&m, &Field::Param("sort".into(), 0)),
        Some(FieldOutcome::TakeTheirs)
    );
    assert_eq!(
        outcome(&m, &Field::Header("x-trace".into(), 0)),
        Some(FieldOutcome::TakeTheirs)
    );
    // the user-added param is kept (ours-only change)
    assert_eq!(
        outcome(&m, &Field::Param("mine".into(), 0)),
        Some(FieldOutcome::KeepOurs)
    );

    // removed by theirs, untouched: removed
    let mut t = base.clone();
    t.params.remove(1);
    let m = merge(Some(&base), &base, &t, &mine);
    assert_eq!(m.merged.params, vec![kv("page", "1")]);
    assert_eq!(
        outcome(&m, &Field::Param("limit".into(), 0)),
        Some(FieldOutcome::TakeTheirs)
    );

    // removed by theirs, edited by ours: conflict
    let mut o = base.clone();
    o.params[1].value = "50".into();
    let m = merge(Some(&base), &o, &t, &mine);
    assert_eq!(m.merged.params.len(), 2);
    assert_eq!(m.merged.params[1].value, "50");
    assert_eq!(
        outcome(&m, &Field::Param("limit".into(), 0)),
        Some(FieldOutcome::Conflict)
    );
    let m = merge(Some(&base), &o, &t, &spec);
    assert_eq!(m.merged.params, vec![kv("page", "1")]);

    // deleted by ours, untouched by theirs: stays deleted
    let mut o = base.clone();
    o.params.remove(0);
    let m = merge(Some(&base), &o, &base, &spec);
    assert_eq!(m.merged.params, vec![kv("limit", "10")]);
    assert_eq!(
        outcome(&m, &Field::Param("page".into(), 0)),
        Some(FieldOutcome::KeepOurs)
    );

    // user-only header kept
    let mut o = base.clone();
    o.headers.push(kv("X-Mine", "1"));
    let m = merge(Some(&base), &o, &base, &spec);
    assert_eq!(m.merged.headers.len(), 2);
    assert_eq!(m.diffs.len(), 1);
    assert_eq!(m.diffs[0].outcome, FieldOutcome::KeepOurs);

    // asserts, captures, scripts, settings, source kept
    let mut o = base.clone();
    o.asserts.push(Assert {
        expr: "status".into(),
        op: AssertOp::Eq,
        value: Some(serde_json::json!(200)),
        enabled: true,
    });
    o.captures.push(Capture {
        var: "id".into(),
        from: "body.id".into(),
        enabled: true,
    });
    o.scripts = Scripts {
        pre: "a".into(),
        post: String::new(),
    };
    o.settings.timeout_ms = Some(5);
    o.source = Some(Source {
        openapi: "api".into(),
        operation: "listPets".into(),
    });
    let mut t = base.clone();
    t.url = "new".into();
    let m = merge(Some(&base), &o, &t, &spec);
    assert_eq!(m.merged.asserts, o.asserts);
    assert_eq!(m.merged.captures, o.captures);
    assert_eq!(m.merged.scripts, o.scripts);
    assert_eq!(m.merged.settings, o.settings);
    assert_eq!(m.merged.source, o.source);
    assert_eq!(m.merged.url, "new");

    // base = None: differences conflict, equal fields do not
    let mut o = base.clone();
    o.url = "ours".into();
    o.params.push(kv("extra", "1"));
    let mut t = base.clone();
    t.url = "theirs".into();
    t.headers[0].value = "text/plain".into();
    let m = merge(None, &o, &t, &mine);
    assert_eq!(m.merged.url, "ours");
    assert!(m.diffs.iter().all(|d| d.outcome == FieldOutcome::Conflict));
    assert_eq!(m.diffs.len(), 3);
    let m = merge(None, &o, &t, &spec);
    assert_eq!(m.merged.url, "theirs");
    assert_eq!(m.merged.headers[0].value, "text/plain");
    // ours' extra param is absent in theirs: conflict, Spec drops it
    assert_eq!(m.merged.params.len(), 2);
}

#[test]
fn disabled_param_vs_changed_default_conflicts() {
    let base = req();
    let mut o = base.clone();
    o.params[0].enabled = false;
    let mut t = base.clone();
    t.params[0].value = "5".into();
    let m = merge(Some(&base), &o, &t, &mine);
    assert_eq!(
        outcome(&m, &Field::Param("page".into(), 0)),
        Some(FieldOutcome::Conflict)
    );
    assert_eq!(m.merged.params[0], off("page", "1"));
}

#[test]
fn user_header_vs_new_spec_header_conflicts() {
    let base = req();
    let mut o = base.clone();
    o.headers.push(kv("X-Id", "mine"));
    let mut t = base.clone();
    t.headers.push(kv("x-id", "spec"));
    let m = merge(Some(&base), &o, &t, &mine);
    assert_eq!(
        outcome(&m, &Field::Header("x-id".into(), 0)),
        Some(FieldOutcome::Conflict)
    );
    assert_eq!(m.merged.headers[1], kv("X-Id", "mine"));
    let m = merge(Some(&base), &o, &t, &spec);
    // ours' spelling kept
    assert_eq!(m.merged.headers[1], kv("X-Id", "spec"));
}

#[test]
fn header_case_change_is_no_diff() {
    let base = req();
    let mut t = base.clone();
    t.headers[0].name = "ACCEPT".into();
    let m = merge(Some(&base), &base, &t, &spec);
    assert!(m.diffs.is_empty());
    assert_eq!(m.merged.headers[0].name, "Accept");
}

#[test]
fn repeated_params_keyed_by_occurrence() {
    let mut base = req();
    base.params = vec![kv("tag", "a"), kv("tag", "b")];
    let mut t = base.clone();
    t.params[1].value = "c".into();
    let m = merge(Some(&base), &base, &t, &mine);
    assert_eq!(m.merged.params[1].value, "c");
    assert_eq!(m.diffs.len(), 1);
    assert_eq!(m.diffs[0].field, Field::Param("tag".into(), 1));
}

#[test]
fn diff_display_strings() {
    let base = req();
    let mut o = base.clone();
    o.params[0] = off("page", "1");
    o.auth = Auth::Bearer {
        token: "{{token}}".into(),
    };
    o.body = Body::Json("{\"a\":1}".into());
    let mut t = base.clone();
    t.params[0].value = "9".into();
    t.auth = Auth::None;
    t.body = Body::Text("hi".into());
    let m = merge(Some(&base), &o, &t, &mine);
    let d = |f: Field| m.diffs.iter().find(|d| d.field == f).unwrap().clone();
    let p = d(Field::Param("page".into(), 0));
    assert_eq!(p.base.as_deref(), Some("1"));
    assert_eq!(p.ours.as_deref(), Some("1 (disabled)"));
    assert_eq!(p.theirs.as_deref(), Some("9"));
    let a = d(Field::Auth);
    assert_eq!(a.ours.as_deref(), Some("Bearer {{token}}"));
    assert_eq!(a.base.as_deref(), Some("Inherit"));
    let b = d(Field::Body);
    assert_eq!(b.ours.as_deref(), Some("json: {\"a\":1}"));
    assert_eq!(b.theirs.as_deref(), Some("text: hi"));
    assert_eq!(b.base.as_deref(), Some("none"));

    assert_eq!(Field::Url.label(), "URL");
    assert_eq!(Field::Param("page".into(), 0).label(), "Query param `page`");
    assert_eq!(
        Field::Param("tag".into(), 1).label(),
        "Query param `tag` (#2)"
    );
    assert_eq!(Field::Header("accept".into(), 0).label(), "Header `accept`");
}

#[test]
fn path_param_value_kept_across_sync() {
    let mut base = req();
    base.url = "{{baseUrl}}/p/:petId".into();
    base.path_params = vec![kv("petId", "")];
    let mut ours = base.clone();
    ours.path_params = vec![kv("petId", "42")];
    let m = merge(Some(&base), &ours, &base, &spec);
    assert_eq!(m.merged.path_params, [kv("petId", "42")]);
    assert_eq!(m.diffs.len(), 1);
    assert_eq!(m.diffs[0].field, Field::PathParam("petId".into(), 0));
    assert_eq!(m.diffs[0].outcome, FieldOutcome::KeepOurs);
    assert_eq!(m.diffs[0].field.label(), "Path param `petId`");
}

#[test]
fn picked_url_reshapes_path_params() {
    let mut base = req();
    base.url = "/p/:petId".into();
    base.path_params = vec![kv("petId", "42")];
    let ours = base.clone();
    let mut theirs = base.clone();
    theirs.url = "/p/:id".into();
    theirs.path_params = vec![kv("id", "")];
    let m = merge(Some(&base), &ours, &theirs, &spec);
    assert_eq!(m.merged.url, "/p/:id");
    assert_eq!(m.merged.path_params, [kv("id", "")]);
}

#[test]
fn renamed_param_has_no_stale_path_diff() {
    let mut base = req();
    base.url = "/p/:petId".into();
    base.path_params = vec![kv("petId", "")];
    let mut ours = base.clone();
    ours.path_params = vec![kv("petId", "42")];
    let mut theirs = base.clone();
    theirs.url = "/p/:id".into();
    theirs.path_params = vec![kv("id", "")];
    let m = merge(Some(&base), &ours, &theirs, &mine);
    assert_eq!(m.merged.url, "/p/:id");
    assert_eq!(m.merged.path_params, [kv("id", "")]);
    assert!(
        m.diffs
            .iter()
            .all(|d| d.field != Field::PathParam("petId".into(), 0)),
        "{:?}",
        m.diffs
    );
    assert!(m.diffs.iter().all(|d| d.outcome != FieldOutcome::Conflict));
}

#[test]
fn url_conflict_keeps_path_diffs_of_either_url() {
    let mut ours = req();
    ours.url = "{{baseUrl}}/p/{{petId}}".into();
    let mut theirs = req();
    theirs.url = "{{baseUrl}}/p/:petId".into();
    theirs.path_params = vec![kv("petId", "x")];
    let m = merge(None, &ours, &theirs, &spec);
    assert_eq!(outcome(&m, &Field::Url), Some(FieldOutcome::Conflict));
    assert_eq!(
        outcome(&m, &Field::PathParam("petId".into(), 0)),
        Some(FieldOutcome::Conflict)
    );
    assert_eq!(m.merged.path_params, [kv("petId", "x")]);
    // Picking mine for the URL leaves no path param behind.
    let m = merge(None, &ours, &theirs, &mine);
    assert_eq!(m.merged.url, ours.url);
    assert!(m.merged.path_params.is_empty());
}
