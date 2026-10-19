//! Import a spec as a brand-new collection folder (R20).

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use indexmap::IndexMap;
use rc_core::collection::{Collection, RelPath, ensure_local_ignored, write_atomic};
use rc_core::format::meta::{
    CollectionMeta, Environment, OpenApiSource, write_collection, write_environment, write_secrets,
};
use rc_core::format::write_request;
use rc_core::fsops::slugify;
use rc_core::model::Scripts;

use crate::{Generated, OpenApiError, ReportItem, Snapshot, generate, load_spec};

const DEFAULT_NAME: &str = "api";

/// A spec read and generated, ready to be written. `Send`: build it off the
/// UI thread, and write it there too.
#[derive(Clone, Debug)]
pub struct ImportPlan {
    pub spec_path: PathBuf,
    pub name: String,
    pub generated: Generated,
    pub snapshot: Snapshot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportEntry {
    pub item: ReportItem,
    /// the request the item is about, once written
    pub request: Option<RelPath>,
}

#[derive(Clone, Debug)]
pub struct ImportResult {
    pub root: PathBuf,
    pub report: Vec<ReportEntry>,
    pub requests: usize,
}

impl ImportPlan {
    /// Read + generate; call off the UI thread.
    pub fn prepare(spec_path: &Path) -> Result<ImportPlan, OpenApiError> {
        let spec = load_spec(spec_path)?;
        let title = spec
            .root()
            .pointer("/info/title")
            .and_then(|t| t.as_str())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(DEFAULT_NAME);
        let name = slugify(title);
        let generated = generate(&spec, &name);
        let spec_path = std::path::absolute(spec_path).map_err(|source| OpenApiError::Io {
            path: spec_path.to_path_buf(),
            source,
        })?;
        Ok(ImportPlan {
            spec_path,
            name,
            generated,
            snapshot: spec.snapshot(),
        })
    }

    /// Folder name suggestion: `name` (R8).
    pub fn folder_name(&self) -> &str {
        &self.name
    }

    /// Write the collection at `dest` (must not exist; R20), atomically via a
    /// temp sibling. Off the UI thread.
    pub fn write(&self, dest: &Path) -> io::Result<ImportResult> {
        let dest = std::path::absolute(dest)?;
        if dest.symlink_metadata().is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", dest.display()),
            ));
        }
        let file_name = dest
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no folder name"))?
            .to_string_lossy()
            .into_owned();
        let parent = dest.parent().map(Path::to_path_buf).unwrap_or_default();
        fs::create_dir_all(&parent)?;
        let tmp = parent.join(format!(".{file_name}.importing-{}", std::process::id()));
        if tmp.symlink_metadata().is_ok() {
            fs::remove_dir_all(&tmp)?;
        }
        fs::create_dir(&tmp)?;
        let result = self
            .write_into(&tmp, &dest)
            .and_then(|r| fs::rename(&tmp, &dest).map(|()| r));
        match result {
            Ok(r) => Ok(ImportResult { root: dest, ..r }),
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp);
                Err(e)
            }
        }
    }

    /// Fill `dir`; `dest` is where it ends up (the source path is relative to it).
    fn write_into(&self, dir: &Path, dest: &Path) -> io::Result<ImportResult> {
        let g = &self.generated;
        let snapshot_rel = format!(".openapi/{}.{}", self.name, self.snapshot.ext);
        let meta = CollectionMeta {
            version: 1,
            name: g.title.clone(),
            vars: IndexMap::from([("baseUrl".to_string(), g.base_url.clone())]),
            headers: Vec::new(),
            auth: g.auth.clone(),
            scripts: Scripts::default(),
            openapi: vec![OpenApiSource {
                name: self.name.clone(),
                source: relative_source(dest, &self.spec_path),
                snapshot: snapshot_rel.clone(),
            }],
        };
        write_atomic(&dir.join("collection.toml"), &write_collection(&meta, None))?;

        for op in &g.operations {
            let path = op.path().to_path(dir);
            write_atomic(&path, &write_request(&op.request, None))?;
        }

        for env in &g.environments {
            let env_file = Collection::environment_file(&env.name)?;
            let e = Environment {
                name: env.name.clone(),
                vars: IndexMap::from([("baseUrl".to_string(), env.base_url.clone())]),
                secret_names: g.secret_vars.clone(),
            };
            write_atomic(&env_file.to_path(dir), &write_environment(&e, None))?;
            if !g.secret_vars.is_empty() {
                let empty: IndexMap<String, String> = g
                    .secret_vars
                    .iter()
                    .map(|n| (n.clone(), String::new()))
                    .collect();
                let secrets = Collection::secrets_file(&env.name)?;
                write_atomic(&secrets.to_path(dir), &write_secrets(&empty, None))?;
            }
        }
        ensure_local_ignored(dir)?;

        let snapshot = dir.join(&snapshot_rel);
        if let Some(p) = snapshot.parent() {
            fs::create_dir_all(p)?;
        }
        fs::write(&snapshot, &self.snapshot.bytes)?;

        let report = g
            .report
            .iter()
            .map(|item| ReportEntry {
                request: item.operation.as_ref().and_then(|key| {
                    g.operations
                        .iter()
                        .find(|o| &o.key == key)
                        .map(|o| o.path())
                }),
                item: item.clone(),
            })
            .collect();
        Ok(ImportResult {
            root: dir.to_path_buf(),
            report,
            requests: g.operations.len(),
        })
    }
}

/// `target` relative to `base` ('/'-joined, with `..` as needed), or absolute
/// when the two share nothing but the filesystem root (P3).
pub fn relative_source(base: &Path, target: &Path) -> String {
    let b: Vec<Component> = base.components().collect();
    let t: Vec<Component> = target.components().collect();
    let common = b.iter().zip(&t).take_while(|(x, y)| x == y).count();
    let rooted = |c: &[Component]| {
        c.iter()
            .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
            .count()
    };
    if common <= rooted(&b).max(rooted(&t)) && (target.is_absolute() || base.is_absolute()) {
        return target.to_string_lossy().into_owned();
    }
    let mut parts: Vec<String> = vec!["..".to_string(); b.len() - common];
    parts.extend(
        t[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}
