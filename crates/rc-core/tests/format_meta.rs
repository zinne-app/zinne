use indexmap::IndexMap;
use rc_core::format::meta::{
    Environment, parse_environment, parse_secrets, write_environment, write_secrets,
};

const ENV: &str = "# local dev environment\nsecrets = [ \"password\" ]   # fill in\n\n[vars]\nbaseUrl   = \"http://localhost:8080\"  # dev server\nemail = 'dev@example.com'\n";
const SECRETS: &str = "# never commit\n[vars]\npassword =   \"hunter2\"   # shh\ntoken = 'abc'\n";

#[test]
fn environment_roundtrip_is_byte_identical() {
    let env = parse_environment("local", ENV).unwrap();
    assert_eq!(write_environment(&env, Some(ENV)), ENV);
}

#[test]
fn secrets_roundtrip_is_byte_identical() {
    let vars = parse_secrets(SECRETS).unwrap();
    assert_eq!(write_secrets(&vars, Some(SECRETS)), SECRETS);
}

#[test]
fn environment_edit_touches_one_line() {
    let mut env = parse_environment("local", ENV).unwrap();
    env.vars.insert("email".into(), "x@y.z".into());
    let out = write_environment(&env, Some(ENV));
    let changed: Vec<_> = out
        .lines()
        .zip(ENV.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed.len(), 1, "{out}");
    assert!(out.contains("x@y.z") && out.contains("# local dev environment"));
}

#[test]
fn fresh_writes_parse_back() {
    let env = Environment {
        name: "e".into(),
        vars: IndexMap::from([("a".to_string(), "1".to_string()), ("b".into(), "2".into())]),
        secret_names: vec!["pw".into()],
    };
    let text = write_environment(&env, None);
    assert_eq!(parse_environment("e", &text).unwrap(), env);
    let secrets = IndexMap::from([("pw".to_string(), "x".to_string())]);
    assert_eq!(
        parse_secrets(&write_secrets(&secrets, None)).unwrap(),
        secrets
    );
}

#[test]
fn removed_var_and_reordered_vars() {
    let mut env = parse_environment("local", ENV).unwrap();
    env.vars.shift_remove("baseUrl");
    let out = write_environment(&env, Some(ENV));
    assert!(!out.contains("baseUrl"));
    assert_eq!(parse_environment("local", &out).unwrap(), env);
}
