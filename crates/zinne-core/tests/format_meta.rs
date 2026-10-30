use indexmap::IndexMap;
use zinne_core::format::meta::{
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

const TYPED: &str =
    "[vars]\nhost = \"localhost\"\nport = 8080   # dev\ndebug = true\nratio = 1.5\n";

#[test]
fn scalar_vars_load_as_strings() {
    let env = parse_environment("e", TYPED).unwrap();
    assert_eq!(env.vars["port"], "8080");
    assert_eq!(env.vars["debug"], "true");
    assert_eq!(env.vars["ratio"], "1.5");
    let secrets = parse_secrets(TYPED).unwrap();
    assert_eq!(secrets["port"], "8080");
    let meta =
        zinne_core::format::meta::parse_collection(&format!("version = 1\nname = \"c\"\n{TYPED}"))
            .unwrap();
    assert_eq!(meta.vars["port"], "8080");
    assert_eq!(meta.vars["debug"], "true");
    assert_eq!(meta.vars["ratio"], "1.5");
}

#[test]
fn non_scalar_vars_are_errors_naming_the_key() {
    for bad in [
        "[vars]\nlist = [1, 2]\n",
        "[vars]\nnested = { a = 1 }\n",
        "[vars]\nwhen = 1979-05-27\n",
    ] {
        let key = bad[7..].split(' ').next().unwrap();
        let err = parse_environment("e", bad).unwrap_err();
        assert!(err.message.contains(key), "{bad}: {}", err.message);
        let err = parse_secrets(bad).unwrap_err();
        assert!(err.message.contains(key), "{bad}: {}", err.message);
    }
}

#[test]
fn typed_vars_roundtrip_byte_identical() {
    let env = parse_environment("e", TYPED).unwrap();
    assert_eq!(write_environment(&env, Some(TYPED)), TYPED);
    let vars = parse_secrets(TYPED).unwrap();
    assert_eq!(write_secrets(&vars, Some(TYPED)), TYPED);
}

#[test]
fn editing_another_var_keeps_typed_value() {
    let mut env = parse_environment("e", TYPED).unwrap();
    env.vars.insert("host".into(), "example.com".into());
    let out = write_environment(&env, Some(TYPED));
    assert_eq!(out, TYPED.replace("\"localhost\"", "\"example.com\""));
    let mut vars = parse_secrets(TYPED).unwrap();
    vars.insert("host".into(), "example.com".into());
    assert_eq!(
        write_secrets(&vars, Some(TYPED)),
        TYPED.replace("\"localhost\"", "\"example.com\"")
    );
}

#[test]
fn changed_typed_var_is_written_as_string() {
    let mut env = parse_environment("e", TYPED).unwrap();
    env.vars.insert("port".into(), "9090".into());
    let out = write_environment(&env, Some(TYPED));
    assert_eq!(out, TYPED.replace("port = 8080", "port = \"9090\""));
    assert_eq!(parse_environment("e", &out).unwrap(), env);
}

#[test]
fn environments_key_round_trips() {
    use zinne_core::format::meta::{parse_collection, write_collection};
    let text = "version = 1\nname = \"A\"\nenvironments = [\"b\", \"a\"]\n";
    let meta = parse_collection(text).unwrap();
    assert_eq!(meta.environments, ["b", "a"]);
    assert_eq!(write_collection(&meta, Some(text)), text);
}

#[test]
fn missing_environments_key_is_empty() {
    use zinne_core::format::meta::{parse_collection, write_collection};
    let text = "version = 1\nname = \"A\"\n";
    let meta = parse_collection(text).unwrap();
    assert_eq!(meta.environments, Vec::<String>::new());
    assert!(!write_collection(&meta, None).contains("environments"));
}

#[test]
fn empty_environments_list_removes_the_key() {
    use zinne_core::format::meta::{parse_collection, write_collection};
    let text = "version = 1\nname = \"A\"\nenvironments = [\"b\"]\n";
    let mut meta = parse_collection(text).unwrap();
    meta.environments.clear();
    assert_eq!(
        write_collection(&meta, Some(text)),
        "version = 1\nname = \"A\"\n"
    );
}
