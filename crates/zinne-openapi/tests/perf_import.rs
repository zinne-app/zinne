//! Release-mode performance check on GitHub's OpenAPI description (1242
//! operations), vendored gzip'd under tests/fixtures/large (see SOURCE.md).
//! Run: cargo test --release -p zinne-openapi --test perf_import -- --ignored --nocapture

use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use tempfile::TempDir;
use zinne_core::collection::Collection;
use zinne_openapi::{ImportPlan, plan_sync};

fn ms(d: Duration) -> u128 {
    d.as_millis()
}

fn count_requests(dir: &Path, top: bool, n: &mut usize) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if top && (name == "environments" || name == ".local" || name == ".openapi") {
                continue;
            }
            count_requests(&path, false, n);
        } else if name.ends_with(".toml")
            && name != "_folder.toml"
            && !(top && name == "collection.toml")
        {
            *n += 1;
        }
    }
}

#[test]
#[ignore = "release performance check; run with --ignored"]
fn github_spec_import_perf() {
    let tmp = TempDir::new().unwrap();
    let gz = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/large/api.github.com.yaml.gz"),
    )
    .unwrap();
    let spec_path = tmp.path().join("api.github.com.yaml");
    let mut yaml = Vec::new();
    GzDecoder::new(&gz[..]).read_to_end(&mut yaml).unwrap();
    fs::write(&spec_path, &yaml).unwrap();

    let t = Instant::now();
    let plan = ImportPlan::prepare(&spec_path).unwrap();
    let prepare = t.elapsed();

    let dest = tmp.path().join("out").join(plan.folder_name());
    let t = Instant::now();
    let result = plan.write(&dest).unwrap();
    let write = t.elapsed();

    // The first load right after the write pays for a cold page cache and is
    // only printed; the bound is on a second, warm load.
    let t = Instant::now();
    Collection::load(&result.root).unwrap();
    let first_load = t.elapsed();
    let t = Instant::now();
    let collection = Collection::load(&result.root).unwrap();
    let load = t.elapsed();

    println!(
        "prepare_ms={} write_ms={} first_load_ms={} load_ms={}",
        ms(prepare),
        ms(write),
        ms(first_load),
        ms(load)
    );

    let mut files = 0;
    count_requests(&result.root, true, &mut files);
    // 1242 operations under `paths`; the spec's `x-webhooks` (275 more, 1517
    // operationIds in all) are not part of the OpenAPI standard and not imported.
    assert_eq!(files, 1242, "request files on disk");
    assert_eq!(result.requests, 1242);
    assert!(
        collection.problems.is_empty(),
        "load problems: {:?}",
        collection.problems.iter().take(5).collect::<Vec<_>>()
    );

    let t = Instant::now();
    let sync = plan_sync(&collection, plan.folder_name(), &spec_path).unwrap();
    let sync_time = t.elapsed();
    println!("sync_plan_ms={}", ms(sync_time));

    assert!(
        sync.is_empty(),
        "self-sync not empty: added={} changed={} removed={} new_envs={} new_secrets={}",
        sync.added.len(),
        sync.changed.len(),
        sync.removed.len(),
        sync.new_environments.len(),
        sync.new_secret_vars.len()
    );

    assert!(prepare < Duration::from_secs(3), "prepare {prepare:?}");
    assert!(write < Duration::from_secs(5), "write {write:?}");
    assert!(load < Duration::from_secs(2), "load {load:?}");
    assert!(
        sync_time < Duration::from_secs(3),
        "sync plan {sync_time:?}"
    );
}
