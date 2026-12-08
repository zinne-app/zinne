use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use indexmap::IndexMap;
use zinne_core::collection::{Collection, Folder, Node, create_collection, write_new_collection};
use zinne_core::format::meta::{CollectionMeta, FolderMeta};
use zinne_core::inherit::{InheritLevel, InheritedScripts, inherited_scripts};
use zinne_core::model::Scripts;

#[test]
fn write_new_collection_refuses_existing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("d");
    fs::create_dir(&dir).unwrap();
    let file = tmp.path().join("f");
    fs::write(&file, "x").unwrap();
    for dest in [&dir, &file] {
        let err = write_new_collection(dest, |_| Ok(())).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }
    assert!(dir.is_dir() && fs::read_dir(&dir).unwrap().next().is_none());
    assert_eq!(fs::read_to_string(&file).unwrap(), "x");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
}

#[test]
fn write_new_collection_cleans_up_on_error() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("c");
    let err = write_new_collection(&dest, |dir| -> io::Result<()> {
        fs::write(dir.join("a.txt"), "a")?;
        Err(io::Error::other("boom"))
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "boom");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn write_new_collection_renames_into_place() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("sub").join("c");
    let n = write_new_collection(&dest, |dir| {
        assert!(
            dir.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".c.importing-")
        );
        fs::write(dir.join("a.txt"), "a")?;
        Ok(7)
    })
    .unwrap();
    assert_eq!(n, 7);
    assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "a");
    assert_eq!(fs::read_dir(tmp.path().join("sub")).unwrap().count(), 1);
}

fn folder(path: &str, scripts: Scripts, children: Vec<Node>) -> Folder {
    Folder {
        path: path.into(),
        name: path.rsplit('/').next().unwrap_or("").into(),
        meta: FolderMeta {
            scripts,
            ..FolderMeta::default()
        },
        children,
    }
}

#[test]
fn inherited_scripts_outermost_first() {
    let cs = Scripts {
        pre: "a".into(),
        post: String::new(),
    };
    let meta = CollectionMeta {
        version: 1,
        environments: Vec::new(),
        name: "t".into(),
        vars: IndexMap::new(),
        headers: Vec::new(),
        auth: Default::default(),
        scripts: cs.clone(),
        openapi: Vec::new(),
    };
    let auth = folder(
        "auth",
        Scripts {
            pre: String::new(),
            post: "b".into(),
        },
        vec![Node::Folder(folder(
            "auth/blank",
            Scripts {
                pre: " \n".into(),
                post: String::new(),
            },
            Vec::new(),
        ))],
    );
    let tree = folder("", cs.clone(), vec![Node::Folder(auth)]);
    let c = Collection {
        root: PathBuf::new(),
        meta,
        tree,
        environments: Vec::new(),
        secrets: HashMap::new(),
        problems: Vec::new(),
        fingerprints: HashMap::new(),
    };
    let got = inherited_scripts(&c, &"auth/blank/login.toml".into());
    assert_eq!(
        got,
        vec![
            InheritedScripts {
                level: InheritLevel::Collection,
                scripts: cs
            },
            InheritedScripts {
                level: InheritLevel::Folder {
                    path: "auth".into(),
                    name: "auth".into()
                },
                scripts: Scripts {
                    pre: String::new(),
                    post: "b".into()
                }
            },
        ]
    );
}

#[test]
fn create_collection_writes_an_empty_loadable_collection() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("my-api");
    let root = create_collection(&dest, "My API").unwrap();
    assert_eq!(root, dest);
    let c = Collection::load(&root).unwrap();
    assert_eq!(c.meta.name, "My API");
    assert_eq!(c.meta.version, 1);
    assert_eq!(c.meta.auth, zinne_core::model::Auth::None);
    assert!(c.tree.children.is_empty());
    assert!(c.problems.is_empty());
    let ignore = fs::read_to_string(root.join(".gitignore")).unwrap();
    assert!(ignore.lines().any(|l| l == ".local/"));
}

#[test]
fn create_collection_refuses_an_existing_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("taken");
    fs::create_dir(&dest).unwrap();
    let err = create_collection(&dest, "Taken").unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert!(fs::read_dir(&dest).unwrap().next().is_none());
}
