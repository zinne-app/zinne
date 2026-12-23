//! Schemas from files and from reflection, and messages as JSON.

use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use prost::Message as _;
use prost_reflect::prost_types::{Any, FileDescriptorSet};
use serde_json::{Value, json};
use zinne_grpc::{CallKind, Reflection, Schema, SchemaError, error_details, split_method};

fn protos() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/protos")
}

fn all() -> Schema {
    Schema::from_files(&[protos().join("all.proto")], &[], &protos()).unwrap()
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn services_and_methods() {
    let schema = all();
    let services = schema.services();
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].name, "demo.v1.Shop");
    let methods: Vec<_> = services[0]
        .methods
        .iter()
        .map(|(n, k)| (n.as_str(), *k))
        .collect();
    let want = [
        ("Get", CallKind::Unary),
        ("List", CallKind::ServerStreaming),
        ("Add", CallKind::ClientStreaming),
        ("Chat", CallKind::Bidirectional),
    ];
    assert_eq!(methods, want);

    let get = schema.method("demo.v1.Shop/Get").unwrap();
    assert_eq!(get.name(), "demo.v1.Shop/Get");
    assert_eq!(get.input(), "demo.v1.Everything");
    assert_eq!(schema.method("/demo.v1.Shop/Get").unwrap(), get);
    assert_eq!(schema.method(" demo.v1.Shop.Get ").unwrap(), get);
    for missing in ["demo.v1.Shop/Nope", "demo.v1.Nope/Get", "", "Get"] {
        let e = schema.method(missing).unwrap_err();
        assert_eq!(e, SchemaError::NoMethod(missing.into()));
    }
}

#[test]
fn method_names() {
    assert_eq!(split_method("a.B/C"), Some(("a.B", "C")));
    assert_eq!(split_method("/B/C "), Some(("B", "C")));
    assert_eq!(split_method("a.B.C"), Some(("a.B", "C")));
    for bad in ["", "/", "a", "a/", "/b", "a/b/c", "a/b?c", "{{m}}/x"] {
        assert_eq!(split_method(bad), None, "{bad}");
    }
}

/// A schema kept on disk is the same after it is read back.
#[test]
fn encoded_and_back() {
    let schema = all();
    let back = Schema::decode(&schema.encode()).unwrap();
    assert_eq!(back.services(), schema.services());
    let method = back.method("demo.v1.Shop/Get").unwrap();
    assert!(method.encode(&method.example()).is_ok());
    assert!(Schema::decode(b"nonsense").is_err());
}

#[test]
fn json_there_and_back() {
    let get = all().method("demo.v1.Shop/Get").unwrap();
    let sent = json!({
        "first_name": "Ann",
        "d": 1.5,
        "i32": -3,
        "i64": "9007199254740993",
        "u64": 7,
        "yes": true,
        "raw": "AAEC",
        "color": "COLOR_RED",
        "tags": ["a", "b"],
        "prices": {"tea": {"currency": "CHF", "units": "3"}},
        "flags": {"1": true},
        "inner": {"text": "in"},
        "at": "2026-02-03T04:05:06Z",
        "lasts": "1.500s",
        "free": {"a": [1, null]},
        "any_json": "x",
        "mask": "firstName,i32",
        "maybe": "5",
        "packed": {"@type": "type.googleapis.com/shared.Money", "currency": "EUR"},
        "set": 0,
    });
    let bytes = get.encode(&sent.to_string()).unwrap();
    let back = parse(&get.decode(&bytes).unwrap());
    for (key, value) in sent.as_object().unwrap() {
        match key.as_str() {
            "u64" => assert_eq!(back[key], json!("7"), "64-bit numbers are text"),
            "free" => assert_eq!(back[key], json!({"a": [1.0, null]})),
            "inner" => assert_eq!(back[key]["text"], json!("in")),
            "packed" => assert_eq!(back[key]["currency"], json!("EUR")),
            _ => assert_eq!(&back[key], value, "{key}"),
        }
    }
    // The names JSON usually has for them work too.
    let camel = get.encode(r#"{"firstName": "Ann"}"#).unwrap();
    assert_eq!(camel, get.encode(r#"{"first_name": "Ann"}"#).unwrap());
}

/// Fields nobody set are there with their default; what can be absent is
/// left out.
#[test]
fn defaults_show() {
    let get = all().method("demo.v1.Shop/Get").unwrap();
    assert_eq!(get.encode("  ").unwrap(), b"");
    let empty = parse(&get.decode(b"").unwrap());
    assert_eq!(empty["first_name"], json!(""));
    assert_eq!(empty["i32"], json!(0));
    assert_eq!(empty["i64"], json!("0"));
    assert_eq!(empty["yes"], json!(false));
    assert_eq!(empty["color"], json!("COLOR_NONE"));
    assert_eq!(empty["tags"], json!([]));
    assert_eq!(empty["prices"], json!({}));
    for absent in ["set", "text", "inner", "at", "maybe"] {
        assert_eq!(empty.get(absent), None, "{absent}");
    }
}

#[test]
fn wrong_messages() {
    let get = all().method("demo.v1.Shop/Get").unwrap();
    for (json, says) in [
        (r#"{"nope": 1}"#, "nope"),
        (r#"{"i32": "x"}"#, "line 1"),
        (r#"{"i32": 1} x"#, "trailing"),
        ("{", "EOF"),
        (r#"{"color": "BLUE"}"#, "line 1"),
    ] {
        let e = get.encode(json).unwrap_err().to_string();
        assert!(e.starts_with("the message isn't a valid demo.v1.Everything: "));
        assert!(e.contains(says), "{json}: {e}");
    }
    let e = get.decode(&[0xff]).unwrap_err().to_string();
    assert!(e.starts_with("the answer isn't a valid demo.v1.Everything: "));
}

#[test]
fn an_example_is_a_valid_message() {
    let get = all().method("demo.v1.Shop/Get").unwrap();
    let text = get.example();
    get.encode(&text).unwrap();
    let example = parse(&text);
    let keys: Vec<_> = example.as_object().unwrap().keys().collect();
    // As written in the file, not by number; one field of the `oneof`, and
    // no message inside itself.
    assert_eq!(keys[..3], ["first_name", "d", "f"]);
    assert_eq!(example["text"], json!(""));
    assert_eq!(example.get("inner"), None);
    assert_eq!(example["children"], json!([]));
    assert_eq!(example["tags"], json!([""]));
    let money = json!({"key": {"currency": "", "units": "0"}});
    assert_eq!(example["prices"], money);
    assert_eq!(example["flags"], json!({"1": false}));
    let list = all().method("demo.v1.Shop/List").unwrap();
    assert_eq!(list.example(), "{}");
}

/// An `Any` of a type the server never described shows its type.
#[test]
fn an_unknown_any() {
    let get = all().method("demo.v1.Shop/Get").unwrap();
    let any = Any {
        type_url: "type.googleapis.com/other.Thing".into(),
        value: vec![8, 1],
    };
    // Field 21, a message.
    let mut bytes = vec![0xaa, 0x01, any.encoded_len() as u8];
    bytes.extend(any.encode_to_vec());
    let back = parse(&get.decode(&bytes).unwrap());
    let want = json!({"@type": "type.googleapis.com/other.Thing"});
    assert_eq!(back["packed"], want);
}

#[test]
fn files_that_dont_compile() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    };
    let load = |file: PathBuf, imports: &[PathBuf]| {
        Schema::from_files(&[file], imports, dir.path()).map_err(|e| e.to_string())
    };
    let bad = write("bad.proto", "syntax = \"proto3\";\nmessage {\n}\n");
    let e = load(bad, &[]).unwrap_err();
    assert!(e.contains("bad.proto"), "{e}");
    let unknown = write(
        "type.proto",
        "syntax = \"proto3\";\nmessage A { Nope n = 1; }\n",
    );
    let e = load(unknown, &[]).unwrap_err();
    assert!(e.contains("Nope"), "{e}");

    // An import from a folder of its own needs that folder named.
    write(
        "lib/x/dep.proto",
        "syntax = \"proto3\";\npackage x;\nmessage D {}\n",
    );
    let uses = "syntax = \"proto3\";\nimport \"x/dep.proto\";\n\
                service S { rpc M(x.D) returns (x.D); }\n";
    let uses = write("api/uses.proto", uses);
    let e = load(uses.clone(), &[]).unwrap_err();
    assert!(e.contains("x/dep.proto"), "{e}");
    let schema = load(uses, &[dir.path().join("lib")]).unwrap();
    assert_eq!(schema.method("S/M").unwrap().input(), "x.D");
}

/// Two files of one folder, one importing the other by the folder's path.
#[test]
fn files_that_import_each_other() {
    let files = [
        protos().join("shared/money.proto"),
        protos().join("all.proto"),
    ];
    let schema = Schema::from_files(&files, &[], &protos()).unwrap();
    assert!(schema.method("demo.v1.Shop/Get").is_ok());
}

/// Answers reflection's questions from `schema`'s files, one file at a time
/// the way Java servers do; `with_deps` is how Go's do it.
fn reflect(schema: &Schema, with_deps: bool, refuse: &[&str]) -> Result<Schema, SchemaError> {
    let set = FileDescriptorSet::decode(schema.encode().as_slice()).unwrap();
    let field = |tag: u8, body: &[u8]| {
        let mut out = vec![tag << 3 | 2];
        prost::encode_length_delimiter(body.len(), &mut out).unwrap();
        out.extend_from_slice(body);
        out
    };
    let mut session = Reflection::default();
    let mut rounds = 0;
    while let Some(ask) = session.next() {
        rounds += 1;
        assert!(rounds < 50);
        let (tag, text) = (ask[0] >> 3, String::from_utf8_lossy(&ask[2..]).into_owned());
        let answer = match tag {
            7 => {
                let names = ["demo.v1.Shop", "grpc.reflection.v1.ServerReflection"];
                let names: Vec<u8> = names
                    .iter()
                    .flat_map(|n| field(1, &field(1, n.as_bytes())))
                    .collect();
                field(6, &names)
            }
            _ if refuse.iter().any(|r| text.contains(r)) => field(7, &field(2, b"not for you")),
            _ => {
                let first = set.file.iter().find(|f| {
                    let mine = format!("{}.", f.package());
                    f.name() == text
                        || (tag == 4 && text.starts_with(&mine) && !f.service.is_empty())
                });
                let first = first.unwrap_or_else(|| panic!("asked for {text}"));
                let files: Vec<u8> = set
                    .file
                    .iter()
                    .filter(|f| with_deps || f.name() == first.name())
                    .flat_map(|f| field(1, &f.encode_to_vec()))
                    .collect();
                field(4, &files)
            }
        };
        session.answer(&answer)?;
    }
    session.finish()
}

#[test]
fn reflection() {
    let schema = all();
    let hidden = "grpc.reflection";
    for with_deps in [false, true] {
        let got = reflect(&schema, with_deps, &[hidden]).unwrap();
        assert_eq!(got.services(), schema.services());
        let get = got.method("demo.v1.Shop/Get").unwrap();
        assert!(get.encode(&get.example()).is_ok());
    }
    // Google's own files are known; another one is needed.
    let got = reflect(&schema, false, &[hidden, "google/protobuf"]).unwrap();
    assert_eq!(got.services(), schema.services());
    let e = reflect(&schema, false, &[hidden, "money"]).unwrap_err();
    assert!(e.to_string().contains("not for you"), "{e}");
    let e = reflect(&schema, false, &[hidden, "demo"]).unwrap_err();
    assert_eq!(e, SchemaError::Refused("not for you".into()));
    let e = Reflection::default().answer(&[0xff]).unwrap_err();
    assert!(matches!(e, SchemaError::Reflection(_)));
}

#[test]
fn details_of_an_error() {
    let detail = |name: &str, value: Vec<u8>| {
        Any {
            type_url: format!("type.googleapis.com/{name}"),
            value,
        }
        .encode_to_vec()
    };
    let money = all().method("demo.v1.Shop/Get").unwrap();
    let packed = money.encode(r#"{"first_name": "x"}"#).unwrap();
    let mut status = vec![0x08, 3];
    for any in [
        // reason "R", domain "d"
        detail("google.rpc.ErrorInfo", b"\x0a\x01R\x12\x01d".to_vec()),
        // retry_delay of 2 s
        detail("google.rpc.RetryInfo", b"\x0a\x02\x08\x02".to_vec()),
        detail("demo.v1.Everything", packed),
        detail("other.Thing", vec![8, 1]),
    ] {
        status.extend([0x1a, any.len() as u8]);
        status.extend(any);
    }
    let got = error_details(&all(), &status);
    let info =
        json!({"@type": "google.rpc.ErrorInfo", "reason": "R", "domain": "d", "metadata": {}});
    assert_eq!(got[0], info);
    assert_eq!(
        got[1],
        json!({"@type": "google.rpc.RetryInfo", "retry_delay": "2s"})
    );
    assert_eq!(got[2]["first_name"], json!("x"));
    assert_eq!(got[3], json!({"@type": "other.Thing"}));
    assert!(error_details(&all(), b"\xff").is_empty());
}

#[test]
fn a_missing_file_or_folder_is_named() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let gone = root.join("tests/gone.proto");
    let e = Schema::from_files(&[gone], &[], root).unwrap_err();
    assert!(e.to_string().starts_with("tests/gone.proto: "), "{e}");
    let folder = root.join("tests/nowhere");
    let e = Schema::from_files(&[root.join("Cargo.toml")], &[folder], root).unwrap_err();
    assert!(e.to_string().starts_with("tests/nowhere: "), "{e}");
}
