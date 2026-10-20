use std::path::PathBuf;
use tempfile::TempDir;
use zinne_history::{HistoryHandle, Owner, SendMeta, StoredSend};
use zinne_http::HttpError;
use zinne_runner::{RunError, RunResult};

fn send(owner: &str, at_ms: i64) -> StoredSend {
    StoredSend {
        meta: SendMeta {
            at_ms,
            collection_root: PathBuf::from("/r"),
            collection_name: "c".into(),
            owner: Owner::Request(owner.into()),
            location: owner.into(),
            method: "GET".into(),
            url: "http://x".into(),
            status: None,
            error: None,
            duration_ms: 1,
            size: 0,
            env: None,
            truncated: false,
        },
        written: String::new(),
        result: RunResult {
            unresolved: vec![],
            sent: None,
            response: Err(RunError::Http(HttpError::Cancelled)),
            asserts: vec![],
            captures: vec![],
            scripts: Default::default(),
            runtime_ops: vec![],
            secret_values: vec![],
        },
    }
}

#[test]
fn lazy_open() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("h/history.sqlite");
    let h = HistoryHandle::new(path.clone());
    assert!(!h.opened());
    assert!(!path.exists());
    h.list(10).recv().unwrap().unwrap();
    assert!(h.opened());
    assert!(path.exists());
}

#[test]
fn ordered_writes() {
    let dir = TempDir::new().unwrap();
    let h = HistoryHandle::new(dir.path().join("h.sqlite"));
    h.insert(send("a.toml", 1));
    h.insert(send("b.toml", 2));
    h.insert(send("c.toml", 3));
    h.clear_owner(PathBuf::from("/r"), Owner::Request("b.toml".into()));
    h.flush().recv().unwrap();
    let list = h.list(10).recv().unwrap().unwrap();
    let at: Vec<_> = list.iter().map(|s| s.meta.at_ms).collect();
    assert_eq!(at, vec![3, 1]);
    let loaded = h.load(list[0].id).recv().unwrap().unwrap().unwrap();
    assert_eq!(loaded.meta, list[0].meta);
    assert_eq!(h.take_error(), None);
}

#[test]
fn unwritable_path_reports_once() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("f");
    std::fs::write(&file, b"x").unwrap();
    let h = HistoryHandle::new(file.join("history.sqlite"));
    for i in 0..3 {
        h.insert(send("a.toml", i));
    }
    h.flush().recv().unwrap();
    assert!(h.take_error().is_some());
    assert_eq!(h.take_error(), None);
}

#[test]
fn corrupt_file_then_clear_all() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("h.sqlite");
    std::fs::write(&path, b"not sqlite").unwrap();
    let h = HistoryHandle::new(path);
    assert!(h.list(10).recv().unwrap().is_err());
    assert_eq!(h.clear_all().recv().unwrap(), Ok(()));
    assert_eq!(h.list(10).recv().unwrap().unwrap(), vec![]);
}

#[test]
fn clear_all_on_healthy_store_keeps_working() {
    let dir = TempDir::new().unwrap();
    let h = HistoryHandle::new(dir.path().join("h.sqlite"));
    h.insert(send("a.toml", 1));
    assert_eq!(h.clear_all().recv().unwrap(), Ok(()));
    assert_eq!(h.list(10).recv().unwrap().unwrap(), vec![]);
    h.insert(send("b.toml", 2));
    h.flush().recv().unwrap();
    assert_eq!(h.list(10).recv().unwrap().unwrap().len(), 1);
    assert_eq!(h.take_error(), None);
}

#[test]
fn builder_runs_on_worker_in_queue_order() {
    use std::sync::{Arc, Mutex};
    let dir = TempDir::new().unwrap();
    let h = HistoryHandle::new(dir.path().join("h.sqlite"));
    let log = Arc::new(Mutex::new(Vec::new()));
    let l = Arc::clone(&log);
    h.insert(send("a.toml", 1));
    h.insert_with(move || {
        l.lock()
            .unwrap()
            .push(std::thread::current().name().map(str::to_string));
        Some(send("b.toml", 2))
    });
    // Queued after the builder, so it sees (and clears) the built row.
    h.clear_owner(PathBuf::from("/r"), Owner::Request("b.toml".into()));
    h.insert_with(|| None);
    h.flush().recv().unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        vec![Some("zinne-history".to_string())]
    );
    let list = h.list(10).recv().unwrap().unwrap();
    let at: Vec<_> = list.iter().map(|s| s.meta.at_ms).collect();
    assert_eq!(at, vec![1]);
    assert_eq!(h.take_error(), None);
}
