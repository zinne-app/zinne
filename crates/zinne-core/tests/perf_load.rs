//! Loading a large collection stays fast. Run in release:
//! `cargo test --release -p zinne-core --test perf_load -- --ignored --nocapture`.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use zinne_core::collection::{Collection, Folder, Node};

/// 500 requests in 25 folders of 20, each folder with its own headers.
fn write_500_requests(root: &Path) {
    fs::write(
        root.join("collection.toml"),
        "version = 1\nname = \"Big\"\n\n[vars]\nbaseUrl = \"http://127.0.0.1:1\"\n\n\
         [headers]\nAccept = \"application/json\"\n",
    )
    .unwrap();
    for f in 0..25 {
        let dir = root.join(format!("folder-{f:02}"));
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("_folder.toml"),
            format!("[headers]\nX-Folder = \"{f}\"\n"),
        )
        .unwrap();
        for r in 0..20 {
            fs::write(
                dir.join(format!("request-{r:02}.toml")),
                format!(
                    "name = \"Request {f}-{r}\"\nmethod = \"POST\"\n\
                     url = \"{{{{baseUrl}}}}/items/{r}\"\n\n[headers]\nX-Request = \"{r}\"\n\n\
                     [body]\ntype = \"json\"\ncontent = '''\n{{ \"id\": {r} }}\n'''\n"
                ),
            )
            .unwrap();
        }
    }
}

fn count_requests(folder: &Folder) -> usize {
    folder
        .children
        .iter()
        .map(|n| match n {
            Node::Folder(f) => count_requests(f),
            Node::Request(_) => 1,
        })
        .sum()
}

#[test]
#[ignore = "perf job: run with --release"]
fn load_500_requests_under_200ms() {
    let dir = tempfile::tempdir().unwrap();
    write_500_requests(dir.path());
    let mut times = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        let c = Collection::load(dir.path()).unwrap();
        times.push(start.elapsed());
        assert_eq!(count_requests(&c.tree), 500);
        assert!(c.problems.is_empty(), "{:?}", c.problems);
    }
    // The median: the first load right after writing the files can include
    // an on-access virus scan of every new file.
    let mut sorted = times.clone();
    sorted.sort();
    let median = sorted[sorted.len() / 2];
    eprintln!("Collection::load of 500 requests: {times:?}, median {median:?}");
    assert!(median < Duration::from_millis(200), "median {median:?}");
}
