use std::path::Path;

use indexmap::IndexMap;
use zinne_core::collection::Collection;
use zinne_core::format::meta::Environment;
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::{VarContext, VarSource};

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Sample collection with every var layer replaced by the given values.
fn base(col: &[(&str, &str)], envs: &[(&str, &[(&str, &str)])]) -> Collection {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-api");
    let mut c = Collection::load(&root).unwrap();
    c.meta.vars = map(col);
    c.environments = envs
        .iter()
        .map(|(n, v)| Environment {
            name: n.to_string(),
            vars: map(v),
            secret_names: vec![],
        })
        .collect();
    c.secrets.clear();
    c
}

fn x_ctx(layers: [bool; 5]) -> (Collection, RuntimeVars) {
    let mut c = base(
        if layers[4] { &[("x", "col")] } else { &[] },
        &[("dev", if layers[3] { &[("x", "env")] } else { &[] })],
    );
    if layers[2] {
        c.secrets.insert("dev".into(), map(&[("x", "secret")]));
    }
    let mut rt = RuntimeVars::default();
    if layers[1] {
        rt.set_collection("x", "rt-col".into());
    }
    if layers[0] {
        rt.set_env("dev", "x", "rt-env".into());
    }
    (c, rt)
}

#[test]
fn precedence_order() {
    let expected = [
        ("rt-env", VarSource::RuntimeEnv),
        ("rt-col", VarSource::RuntimeCollection),
        ("secret", VarSource::Secret),
        ("env", VarSource::Environment),
        ("col", VarSource::Collection),
    ];
    for (start, (want, want_src)) in expected.iter().enumerate() {
        let mut layers = [false; 5];
        for l in layers.iter_mut().skip(start) {
            *l = true;
        }
        let (c, rt) = x_ctx(layers);
        let ctx = VarContext::new(&c, Some("dev"), &rt);
        let (v, s) = ctx.lookup("x").unwrap();
        assert_eq!((v.as_str(), s), (*want, *want_src));
    }
    let (c, rt) = x_ctx([false; 5]);
    assert!(VarContext::new(&c, Some("dev"), &rt).lookup("x").is_none());
}

#[test]
fn env_switch_changes_value() {
    let c = base(
        &[],
        &[
            ("local", &[("baseUrl", "http://localhost")]),
            ("staging", &[("baseUrl", "https://stg")]),
        ],
    );
    let rt = RuntimeVars::default();
    let l = VarContext::new(&c, Some("local"), &rt).interpolate("{{baseUrl}}");
    let s = VarContext::new(&c, Some("staging"), &rt).interpolate("{{baseUrl}}");
    assert_eq!(l.text, "http://localhost");
    assert_eq!(s.text, "https://stg");
}

#[test]
fn nested_expansion() {
    let c = base(
        &[
            ("url", "{{baseUrl}}/v1"),
            ("baseUrl", "http://{{host}}"),
            ("host", "h"),
        ],
        &[],
    );
    let rt = RuntimeVars::default();
    let r = VarContext::new(&c, None, &rt).interpolate("{{url}}");
    assert_eq!(r.text, "http://h/v1");
    assert!(r.unresolved.is_empty());
}

#[test]
fn unresolved_left_literal_and_reported() {
    let c = base(&[], &[]);
    let rt = RuntimeVars::default();
    let input = "a {{missing}} b {{ missing }}";
    let r = VarContext::new(&c, None, &rt).interpolate(input);
    assert_eq!(r.text, input);
    assert_eq!(r.unresolved, ["missing"]);
}

#[test]
fn nested_unresolved_reported_in_order() {
    let c = base(&[("a", "{{n1}}{{n2}}")], &[]);
    let rt = RuntimeVars::default();
    let r = VarContext::new(&c, None, &rt).interpolate("{{a}} {{n2}} {{n0}}");
    assert_eq!(r.text, "{{n1}}{{n2}} {{n2}} {{n0}}");
    assert_eq!(r.unresolved, ["n1", "n2", "n0"]);
}

#[test]
fn cyclic_vars_terminate() {
    let c = base(&[("a", "{{b}}"), ("b", "{{a}}")], &[]);
    let rt = RuntimeVars::default();
    let r = VarContext::new(&c, None, &rt).interpolate("{{a}}");
    assert!(r.unresolved.iter().any(|n| n == "a" || n == "b"));
}

#[test]
fn fan_out_cycle_is_bounded() {
    // Each var references the next one twenty times, and the last loops back.
    let names: Vec<String> = (0..8).map(|i| format!("v{i}")).collect();
    let owned: Vec<(String, String)> = (0..8)
        .map(|i| {
            let next = &names[(i + 1) % 8];
            (names[i].clone(), format!("{{{{{next}}}}}").repeat(20))
        })
        .collect();
    let pairs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let c = base(&pairs, &[]);
    let rt = RuntimeVars::default();
    let start = std::time::Instant::now();
    let r = VarContext::new(&c, None, &rt).interpolate("{{v0}}");
    assert!(start.elapsed().as_secs() < 5);
    assert!(!r.unresolved.is_empty());
}

#[test]
fn depth_limit_is_ten() {
    // chain n0 -> n1 -> ... -> n12 -> "end"
    let owned: Vec<(String, String)> = (0..13)
        .map(|i| {
            let v = if i == 12 {
                "end".into()
            } else {
                format!("{{{{n{}}}}}", i + 1)
            };
            (format!("n{i}"), v)
        })
        .collect();
    let pairs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let c = base(&pairs, &[]);
    let rt = RuntimeVars::default();
    let ctx = VarContext::new(&c, None, &rt);
    assert_eq!(ctx.interpolate("{{n3}}").text, "end");
    assert_eq!(ctx.interpolate("{{n2}}").text, "{{n12}}");
    let r = ctx.interpolate("{{n0}}");
    assert_eq!(r.text, "{{n10}}");
    assert_eq!(r.unresolved, ["n10"]);
}

#[test]
fn scanner_edge_cases() {
    let c = base(&[("a", "A")], &[]);
    let rt = RuntimeVars::default();
    let ctx = VarContext::new(&c, None, &rt);
    for s in ["{{}}", "{{ }}", "open {{a", "x {{", "}} {{a}}x}}"] {
        let r = ctx.interpolate(s);
        assert!(r.unresolved.is_empty(), "{s}");
    }
    assert_eq!(ctx.interpolate("{{}}").text, "{{}}");
    assert_eq!(ctx.interpolate("open {{a").text, "open {{a");
    assert_eq!(ctx.interpolate("{{ a }}-{{a}}").text, "A-A");
    assert_eq!(ctx.interpolate("{{{a}}}").text, "{A}");
    assert_eq!(ctx.interpolate("héllo {{a}} wörld").text, "héllo A wörld");
}

#[test]
fn dynamic_vars() {
    let c = base(&[], &[]);
    let rt = RuntimeVars::default();
    let ctx = VarContext::new(&c, None, &rt);
    let g = ctx.interpolate("{{$guid}}");
    assert!(uuid::Uuid::parse_str(&g.text).is_ok());
    assert_ne!(g.text, ctx.interpolate("{{$guid}}").text);
    let t: i64 = ctx.interpolate("{{$timestamp}}").text.parse().unwrap();
    let now = chrono::Utc::now().timestamp();
    assert!((now - t).abs() <= 5);
    let iso = ctx.interpolate("{{$isoTimestamp}}").text;
    assert!(chrono::DateTime::parse_from_rfc3339(&iso).is_ok());
    for _ in 0..50 {
        let n: u32 = ctx.interpolate("{{$randomInt}}").text.parse().unwrap();
        assert!(n <= 1000);
    }
    let r = ctx.interpolate("{{$nope}}");
    assert_eq!(r.text, "{{$nope}}");
    assert_eq!(r.unresolved, ["$nope"]);
    assert_eq!(ctx.lookup("$timestamp").unwrap().1, VarSource::Dynamic);
}

#[test]
fn no_env_selected() {
    let mut c = base(&[("a", "col"), ("b", "col-b")], &[("dev", &[("a", "env")])]);
    c.secrets.insert("dev".into(), map(&[("s", "secret")]));
    let mut rt = RuntimeVars::default();
    rt.set_collection("a", "rt-col".into());
    rt.set_env("dev", "b", "rt-env".into());
    let ctx = VarContext::new(&c, None, &rt);
    assert_eq!(ctx.lookup("a").unwrap().0, "rt-col");
    assert_eq!(ctx.lookup("b").unwrap().0, "col-b");
    assert!(ctx.lookup("s").is_none());
}

#[test]
fn secret_names_come_from_the_active_environment() {
    let mut c = base(
        &[("col", "1")],
        &[("dev", &[("plain", "p")]), ("prod", &[])],
    );
    c.environments[0].secret_names = vec!["declared".into()];
    c.secrets.insert("dev".into(), map(&[("filed", "s")]));
    let mut rt = RuntimeVars::default();
    rt.set_env("dev", "declared", "captured".into());
    rt.set_env("dev", "filed", "captured".into());
    let ctx = VarContext::new(&c, Some("dev"), &rt);
    // Secret whatever layer resolves it: declared in `secrets = [..]`, or in
    // the secrets file.
    assert_eq!(
        ctx.lookup("declared"),
        Some(("captured".into(), VarSource::RuntimeEnv))
    );
    assert!(ctx.is_secret("declared"));
    assert!(ctx.is_secret("filed"));
    assert!(!ctx.is_secret("plain"));
    assert!(!ctx.is_secret("col"));
    // Only for the active environment.
    let ctx = VarContext::new(&c, Some("prod"), &rt);
    assert!(!ctx.is_secret("declared"));
    let ctx = VarContext::new(&c, None, &rt);
    assert!(!ctx.is_secret("filed"));
}

#[test]
fn dynamic_names_all_resolve() {
    use zinne_core::vars::{DYNAMIC_NAMES, dynamic_value};
    for n in DYNAMIC_NAMES {
        assert!(dynamic_value(n).is_some(), "{n}");
    }
    assert!(dynamic_value("$nope").is_none());
    for _ in 0..200 {
        let u = dynamic_value("$randomUUID").unwrap();
        assert_eq!(u.len(), 36);
        assert!(u.parse::<uuid::Uuid>().is_ok());
        let c = dynamic_value("$randomAlphaNumeric").unwrap();
        assert!(
            c.len() == 1
                && c.chars()
                    .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
        );
        assert!(matches!(
            dynamic_value("$randomBoolean").unwrap().as_str(),
            "true" | "false"
        ));
        let ip = dynamic_value("$randomIP").unwrap();
        let parts: Vec<&str> = ip.split('.').collect();
        assert_eq!(parts.len(), 4);
        assert!(
            parts
                .iter()
                .all(|p| p.parse::<u16>().is_ok_and(|n| n <= 255))
        );
        let e = dynamic_value("$randomEmail").unwrap();
        let digits = e
            .strip_prefix("user")
            .and_then(|r| r.strip_suffix("@example.com"))
            .unwrap();
        assert!((1..=4).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit()));
        let p = dynamic_value("$randomPassword").unwrap();
        assert!(p.len() == 15 && p.chars().all(|c| c.is_ascii_alphanumeric()));
    }
}

#[test]
fn interpolate_new_dynamic() {
    let c = base(&[], &[]);
    let rt = RuntimeVars::default();
    let r = VarContext::new(&c, None, &rt).interpolate("{{$randomBoolean}}");
    assert!(r.text == "true" || r.text == "false");
    assert!(r.unresolved.is_empty());
}

#[test]
fn locals_win_over_runtime() {
    let c = base(&[], &[("dev", &[])]);
    let mut rt = RuntimeVars::default();
    rt.set_env("dev", "a", "r".into());
    let locals = map(&[("a", "l")]);
    let ctx = VarContext::new(&c, Some("dev"), &rt).with_locals(&locals);
    assert_eq!(ctx.interpolate("{{a}}").text, "l");
    assert_eq!(ctx.lookup("a"), Some(("l".to_string(), VarSource::Local)));
}

#[test]
fn secret_values_from_any_layer() {
    let mut c = base(&[], &[("local", &[])]);
    c.environments[0].secret_names = vec!["token".into()];
    c.secrets
        .insert("local".into(), map(&[("password", "file"), ("empty", "")]));
    let mut rt = RuntimeVars::default();
    rt.set_env("local", "token", "abc".into());
    let locals = map(&[("password", "pw")]);
    let ctx = VarContext::new(&c, Some("local"), &rt).with_locals(&locals);
    assert!(ctx.is_secret("password"));
    // Every layer's value, highest priority first: the scopes a script reads
    // (`pm.environment`, `pm.collectionVariables`) skip layers, so a shadowed
    // value can still be printed.
    assert_eq!(ctx.secret_values(), ["abc", "pw", "file"]);
}

/// I1: `pm.collectionVariables.set('token', ..)` shadows the secrets file in
/// the full priority, but `pm.environment.get('token')` still reads the file.
#[test]
fn secret_values_include_shadowed_layers() {
    let mut c = base(
        &[("token", "coll-{{suffix}}")],
        &[("staging", &[("suffix", "sfx")])],
    );
    c.environments[0].secret_names = vec!["token".into()];
    c.secrets
        .insert("staging".into(), map(&[("token", "S-file")]));
    let mut rt = RuntimeVars::default();
    rt.set_collection("token", "B-runtime".into());
    let ctx = VarContext::new(&c, Some("staging"), &rt);
    assert_eq!(ctx.secret_values(), ["B-runtime", "S-file", "coll-sfx"]);
    // Duplicates across layers appear once.
    rt.set_collection("token", "S-file".into());
    let ctx = VarContext::new(&c, Some("staging"), &rt);
    assert_eq!(ctx.secret_values(), ["S-file", "coll-sfx"]);
}

#[test]
fn data_beats_environment_and_runtime() {
    let c = base(&[], &[("dev", &[("x", "env")])]);
    let mut rt = RuntimeVars::default();
    rt.set_env("dev", "x", "rt".into());
    let data = map(&[("x", "data")]);
    let ctx = VarContext::new(&c, Some("dev"), &rt).with_data(&data);
    assert_eq!(ctx.interpolate("{{x}}").text, "data");
    assert_eq!(ctx.lookup("x").unwrap().1, VarSource::Data);
}

#[test]
fn locals_beat_data() {
    let c = base(&[], &[("dev", &[])]);
    let rt = RuntimeVars::default();
    let data = map(&[("x", "data")]);
    let locals = map(&[("x", "loc")]);
    let a = VarContext::new(&c, Some("dev"), &rt)
        .with_data(&data)
        .with_locals(&locals);
    let b = VarContext::new(&c, Some("dev"), &rt)
        .with_locals(&locals)
        .with_data(&data);
    for ctx in [a, b] {
        assert_eq!(ctx.interpolate("{{x}}").text, "loc");
        assert_eq!(ctx.lookup("x").unwrap().1, VarSource::Local);
    }
}

#[test]
fn data_name_with_space() {
    let c = base(&[], &[]);
    let rt = RuntimeVars::default();
    let data = map(&[("user name", "u1"), ("e-mail", "a@b.c")]);
    let ctx = VarContext::new(&c, None, &rt).with_data(&data);
    let r = ctx.interpolate("{{user name}} {{e-mail}}");
    assert_eq!(r.text, "u1 a@b.c");
    assert!(r.unresolved.is_empty());
}

#[test]
fn data_secret_name_masked() {
    let mut c = base(&[], &[("dev", &[])]);
    c.environments[0].secret_names = vec!["password".into()];
    let rt = RuntimeVars::default();
    let data = map(&[("password", "s3cret")]);
    let ctx = VarContext::new(&c, Some("dev"), &rt).with_data(&data);
    assert!(ctx.is_secret("password"));
    assert!(ctx.secret_values().contains(&"s3cret".to_string()));
}

#[test]
fn no_data_unchanged() {
    let c = base(&[], &[("dev", &[("x", "env")])]);
    let rt = RuntimeVars::default();
    let ctx = VarContext::new(&c, Some("dev"), &rt);
    assert_eq!(
        ctx.lookup("x"),
        Some(("env".to_string(), VarSource::Environment))
    );
}
