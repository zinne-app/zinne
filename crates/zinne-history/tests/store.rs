use std::path::{Path, PathBuf};
use tempfile::TempDir;
use uuid::Uuid;
use zinne_history::{HistoryError, HistoryStore, MAX_SENDS, Owner, SendMeta, StoredSend};
use zinne_http::HttpError;
use zinne_runner::{RunError, RunResult};

fn send(root: &Path, owner: Owner, at_ms: i64) -> StoredSend {
    send_at(root, owner, at_ms, "x.toml")
}

fn send_at(root: &Path, owner: Owner, at_ms: i64, location: &str) -> StoredSend {
    StoredSend {
        meta: SendMeta {
            at_ms,
            collection_root: root.to_path_buf(),
            collection_name: "c".into(),
            owner,
            location: location.into(),
            method: "GET".into(),
            url: "http://x".into(),
            status: Some(200),
            error: None,
            duration_ms: 5,
            size: 7,
            env: Some("dev".into()),
            truncated: false,
        },
        written: "name = \"x\"\n".into(),
        result: RunResult {
            unresolved: vec![],
            sent: None,
            response: Err(RunError::Http(HttpError::Cancelled)),
            asserts: vec![],
            captures: vec![],
            scripts: Default::default(),
            runtime_ops: vec![],
            secret_values: vec![],
            next_request: None,
        },
    }
}

fn open(dir: &TempDir) -> HistoryStore {
    HistoryStore::open(&dir.path().join("sub/h.sqlite")).unwrap()
}

fn req(p: &str) -> Owner {
    Owner::Request(p.into())
}

fn owners(s: &HistoryStore) -> Vec<(Owner, String)> {
    let mut v: Vec<_> = s
        .list(100)
        .unwrap()
        .into_iter()
        .map(|x| (x.meta.owner, x.meta.location))
        .collect();
    v.sort_by_key(|(o, l)| (o.to_key(), l.clone()));
    v
}

#[test]
fn insert_list_load_round_trip() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let root = PathBuf::from("/r");
    let sends: Vec<_> = [1, 3, 2]
        .iter()
        .map(|t| send(&root, req("x.toml"), *t))
        .collect();
    let ids: Vec<i64> = sends.iter().map(|x| s.insert(x).unwrap()).collect();
    let list = s.list(10).unwrap();
    assert_eq!(
        list.iter().map(|x| x.id).collect::<Vec<_>>(),
        vec![ids[1], ids[2], ids[0]]
    );
    assert_eq!(list[0].meta, sends[1].meta);
    assert_eq!(s.load(ids[1]).unwrap().unwrap(), sends[1]);
    assert_eq!(s.load(9999).unwrap(), None);
}

#[test]
fn cap_drops_oldest() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let root = PathBuf::from("/r");
    for t in 0..(MAX_SENDS as i64 + 5) {
        s.insert(&send(&root, req("x.toml"), t)).unwrap();
    }
    let list = s.list(2000).unwrap();
    assert_eq!(list.len(), MAX_SENDS);
    assert!(list.iter().all(|x| x.meta.at_ms >= 5));
}

#[test]
fn rekey_under_moves_request_and_folder() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let root = PathBuf::from("/r");
    for (i, p) in ["a/x.toml", "a/b/y.toml", "ab/z.toml"].iter().enumerate() {
        s.insert(&send_at(&root, req(p), i as i64, p)).unwrap();
    }
    s.rekey_under(&root, "a", "c").unwrap();
    assert_eq!(
        owners(&s),
        vec![
            (req("ab/z.toml"), "ab/z.toml".to_string()),
            (req("c/b/y.toml"), "c/b/y.toml".to_string()),
            (req("c/x.toml"), "c/x.toml".to_string()),
        ]
    );
}

#[test]
fn detach_under_gives_each_request_its_own_id() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let root = PathBuf::from("/r");
    s.insert(&send_at(&root, req("a/x.toml"), 1, "a/x.toml"))
        .unwrap();
    s.insert(&send_at(&root, req("a/x.toml"), 2, "a/x.toml"))
        .unwrap();
    s.insert(&send_at(&root, req("a/y.toml"), 3, "a/y.toml"))
        .unwrap();
    s.detach_under(&root, "a").unwrap();
    s.insert(&send_at(&root, req("a/x.toml"), 4, "a/x.toml"))
        .unwrap();
    let list = s.list(10).unwrap();
    let by_at = |at: i64| {
        list.iter()
            .find(|x| x.meta.at_ms == at)
            .unwrap()
            .meta
            .owner
            .clone()
    };
    assert!(matches!(by_at(1), Owner::Deleted(_)));
    assert_eq!(by_at(1), by_at(2));
    assert!(matches!(by_at(3), Owner::Deleted(_)));
    assert_ne!(by_at(1), by_at(3));
    assert_eq!(by_at(4), req("a/x.toml"));
}

#[test]
fn clear_owner_is_scoped_to_root() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    s.insert(&send(Path::new("/r1"), req("x.toml"), 1)).unwrap();
    s.insert(&send(Path::new("/r2"), req("x.toml"), 2)).unwrap();
    s.clear_owner(Path::new("/r1"), &req("x.toml")).unwrap();
    let list = s.list(10).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].meta.collection_root, PathBuf::from("/r2"));
}

#[test]
fn draft_alias_catches_late_insert() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let root = PathBuf::from("/r");
    let u = Uuid::new_v4();
    s.rekey(&root, &Owner::Draft(u), &req("x.toml")).unwrap();
    s.insert(&send(&root, Owner::Draft(u), 1)).unwrap();
    assert_eq!(s.list(10).unwrap()[0].meta.owner, req("x.toml"));
}

#[test]
fn reopen_keeps_rows() {
    let dir = TempDir::new().unwrap();
    let root = PathBuf::from("/r");
    {
        let mut s = open(&dir);
        s.insert(&send(&root, req("x.toml"), 1)).unwrap();
    }
    assert_eq!(open(&dir).list(10).unwrap().len(), 1);
}

#[test]
fn owner_keys_round_trip() {
    let u = Uuid::new_v4();
    for o in [req("a/b.toml"), Owner::Draft(u), Owner::Deleted(u)] {
        assert_eq!(Owner::from_key(&o.to_key()), Some(o));
    }
    assert_eq!(Owner::from_key("nope"), None);
}

#[cfg(unix)]
fn bad_path() -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(vec![0xff, 0xfe]))
}

#[cfg(unix)]
#[test]
fn non_utf8_root_is_an_error_not_a_panic() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    assert!(s.insert(&send(&bad_path(), req("x.toml"), 1)).is_err());
}

#[cfg(unix)]
#[test]
fn unencodable_result_is_an_encode_error() {
    use zinne_http::{PreparedBody, PreparedPart, PreparedPartKind, PreparedRequest};
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let mut x = send(Path::new("/r"), req("x.toml"), 1);
    x.result.sent = Some(PreparedRequest {
        method: "POST".into(),
        url: "http://x".into(),
        headers: vec![],
        body: PreparedBody::Multipart(vec![PreparedPart {
            name: "f".into(),
            kind: PreparedPartKind::File { path: bad_path() },
        }]),
        timeout: None,
        follow_redirects: true,
        skip_tls_verify: false,
    });
    assert!(matches!(s.insert(&x), Err(HistoryError::Encode(_))));
    assert!(s.list(10).unwrap().is_empty());
}

#[test]
fn renames_and_detach_in_one_root_leave_the_other_alone() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let (r1, r2) = (PathBuf::from("/r1"), PathBuf::from("/r2"));
    let u = Uuid::new_v4();
    s.insert(&send_at(&r2, req("a/x.toml"), 1, "a/x.toml"))
        .unwrap();
    s.rekey(&r2, &Owner::Draft(u), &req("a/x.toml")).unwrap();
    s.insert(&send_at(&r1, req("a/x.toml"), 2, "a/x.toml"))
        .unwrap();
    s.rekey_under(&r1, "a", "b").unwrap();
    s.rekey(&r1, &req("b/x.toml"), &req("q.toml")).unwrap();
    s.detach_under(&r1, "q.toml").unwrap();
    let kept = |s: &HistoryStore| {
        let l = s.list(10).unwrap();
        let m = &l
            .iter()
            .find(|x| x.meta.collection_root == r2)
            .unwrap()
            .meta;
        (m.owner.clone(), m.location.clone())
    };
    assert_eq!(kept(&s), (req("a/x.toml"), "a/x.toml".to_string()));
    // r2's alias is untouched too.
    s.insert(&send_at(&r2, Owner::Draft(u), 3, "a/x.toml"))
        .unwrap();
    assert_eq!(s.list(10).unwrap()[0].meta.owner, req("a/x.toml"));
}

#[test]
fn rename_after_save_moves_the_alias() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let root = PathBuf::from("/r");
    let u = Uuid::new_v4();
    s.rekey(&root, &Owner::Draft(u), &req("a/x.toml")).unwrap();
    s.rekey_under(&root, "a", "c").unwrap();
    s.insert(&send(&root, Owner::Draft(u), 1)).unwrap();
    assert_eq!(s.list(10).unwrap()[0].meta.owner, req("c/x.toml"));
}

#[test]
fn detach_after_save_repoints_the_alias() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let root = PathBuf::from("/r");
    let u = Uuid::new_v4();
    s.rekey(&root, &Owner::Draft(u), &req("a/x.toml")).unwrap();
    s.insert(&send_at(&root, req("a/x.toml"), 1, "a/x.toml"))
        .unwrap();
    s.detach_under(&root, "a").unwrap();
    s.insert(&send(&root, Owner::Draft(u), 2)).unwrap();
    let l = s.list(10).unwrap();
    assert!(matches!(l[0].meta.owner, Owner::Deleted(_)));
    assert_eq!(l[0].meta.owner, l[1].meta.owner);
}

#[test]
fn rekey_under_moves_location_of_draft_and_deleted_rows() {
    let dir = TempDir::new().unwrap();
    let mut s = open(&dir);
    let root = PathBuf::from("/r");
    let draft = Owner::Draft(Uuid::new_v4());
    let deleted = Owner::Deleted(Uuid::new_v4());
    s.insert(&send_at(&root, draft.clone(), 1, "a/x.toml"))
        .unwrap();
    s.insert(&send_at(&root, deleted.clone(), 2, "a/y.toml"))
        .unwrap();
    s.insert(&send_at(&root, draft.clone(), 3, "b/z.toml"))
        .unwrap();
    s.rekey_under(&root, "a", "c").unwrap();
    let mut want = vec![
        (draft.clone(), "c/x.toml".to_string()),
        (deleted, "c/y.toml".to_string()),
        (draft, "b/z.toml".to_string()),
    ];
    want.sort_by_key(|(o, l)| (o.to_key(), l.clone()));
    assert_eq!(owners(&s), want);
}

/// Every file in `dir`, raw.
fn raw_bytes(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            out.push((p.clone(), std::fs::read(&p).unwrap()));
        }
    }
    out
}

fn holds(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn cleared_rows_leave_no_bytes_behind() {
    for all in [false, true] {
        let dir = TempDir::new().unwrap();
        let mut s = open(&dir);
        let root = PathBuf::from("/r");
        let mut gone = send(&root, req("gone.toml"), 1);
        gone.written = "url = \"ZZ-DISTINCTIVE-CLEARED-TEXT\"\n".into();
        s.insert(&gone).unwrap();
        s.insert(&send(&root, req("kept.toml"), 2)).unwrap();
        let sub = dir.path().join("sub");
        assert!(
            raw_bytes(&sub)
                .iter()
                .any(|(_, b)| holds(b, "ZZ-DISTINCTIVE-CLEARED-TEXT")),
            "the row was written"
        );
        if all {
            s.clear_all().unwrap();
        } else {
            s.clear_owner(&root, &req("gone.toml")).unwrap();
        }
        for (path, bytes) in raw_bytes(&sub) {
            assert!(
                !holds(&bytes, "ZZ-DISTINCTIVE-CLEARED-TEXT"),
                "{} still holds the cleared row (all = {all})",
                path.display()
            );
        }
    }
}
