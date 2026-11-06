use std::collections::HashMap;
use std::path::PathBuf;

use indexmap::IndexMap;
use zinne_core::collection::{Collection, Folder};
use zinne_core::format::meta::{CollectionMeta, Environment, FolderMeta};
use zinne_core::model::{Auth, Scripts};
use zinne_core::runtime::RuntimeVars;
use zinne_script::Vars;

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn collection() -> Collection {
    Collection {
        root: PathBuf::new(),
        meta: CollectionMeta {
            version: 1,
            environments: Vec::new(),
            name: "t".into(),
            vars: map(&[("c", "collection")]),
            headers: vec![],
            auth: Auth::None,
            scripts: Scripts::default(),
            openapi: Vec::new(),
        },
        tree: Folder {
            path: "".into(),
            name: "".into(),
            meta: FolderMeta::default(),
            children: vec![],
        },
        environments: vec![
            Environment {
                name: "dev".into(),
                vars: map(&[("e", "dev-env")]),
                secret_names: vec!["s".into()],
            },
            Environment {
                name: "prod".into(),
                vars: map(&[("e", "prod-env")]),
                secret_names: vec![],
            },
        ],
        secrets: HashMap::from([
            ("dev".to_string(), map(&[("s", "dev-secret")])),
            ("prod".to_string(), map(&[("s", "prod-secret")])),
        ]),
        problems: vec![],
        fingerprints: HashMap::new(),
    }
}

fn runtime() -> RuntimeVars {
    RuntimeVars {
        collection: map(&[("rc", "runtime-collection")]),
        env: IndexMap::from([
            ("dev".to_string(), map(&[("re", "runtime-dev")])),
            ("prod".to_string(), map(&[("re", "runtime-prod")])),
        ]),
        ..Default::default()
    }
}

#[test]
fn from_layers_takes_the_active_environment() {
    let local = map(&[("l", "local")]);
    let vars = Vars::from_layers(&collection(), Some("dev"), &runtime(), &local);
    assert_eq!(
        vars,
        Vars {
            env_name: Some("dev".into()),
            local,
            runtime_env: map(&[("re", "runtime-dev")]),
            runtime_collection: map(&[("rc", "runtime-collection")]),
            secrets: map(&[("s", "dev-secret")]),
            environment: map(&[("e", "dev-env")]),
            collection: map(&[("c", "collection")]),
            data: IndexMap::new(),
        }
    );
}

#[test]
fn from_layers_without_environment() {
    let vars = Vars::from_layers(&collection(), None, &runtime(), &IndexMap::new());
    assert_eq!(
        vars,
        Vars {
            runtime_collection: map(&[("rc", "runtime-collection")]),
            collection: map(&[("c", "collection")]),
            ..Vars::default()
        }
    );
}
