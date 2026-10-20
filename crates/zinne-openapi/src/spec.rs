//! Loading an OpenAPI document, resolving `$ref`s across files, and bundling
//! a multi-file spec into one self-contained snapshot (R6).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use url::Url;

use crate::error::OpenApiError;
use crate::report::{ReportItem, ReportKind};

/// The longest `$ref` chain [`Spec::resolve`] follows.
const MAX_HOPS: usize = 32;
/// Where a bundle embeds the external documents.
const BUNDLE_KEY: &str = "x-rc-files";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecVersion {
    V3_0,
    V3_1,
}

/// A document of a loaded spec; `DocId(0)` is the root document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocId(pub usize);

/// The end of a `$ref` chain.
#[derive(Debug, PartialEq)]
pub enum Resolved<'a> {
    /// A non-ref value, and the document it lives in.
    Found(DocId, &'a Value),
    /// An `http(s)://` ref, as written; it is never fetched.
    Remote(String),
    /// A missing file or location, or a cycle; the message names the ref.
    Broken(String),
}

/// The bytes to store under `.openapi/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub bytes: Vec<u8>,
    /// `"json"` or `"yaml"`.
    pub ext: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Json,
    Yaml,
}

impl Format {
    fn ext(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Yaml => "yaml",
        }
    }
}

/// Where the file part of a `$ref` points, decided while loading.
#[derive(Debug)]
enum Link {
    Doc(DocId),
    Remote,
    Broken(String),
}

struct Doc {
    /// Canonical path.
    path: PathBuf,
    value: Value,
    /// The file part (before `#`) of each `$ref` in this document.
    links: HashMap<String, Link>,
}

/// A loaded spec: the root document plus every file its `$ref`s reach.
pub struct Spec {
    docs: Vec<Doc>,
    /// Canonical and as-joined paths of every loaded document.
    paths: HashMap<PathBuf, DocId>,
    version: SpecVersion,
    problems: Vec<ReportItem>,
    source: Vec<u8>,
    format: Format,
}

impl fmt::Debug for Spec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spec")
            .field(
                "docs",
                &self.docs.iter().map(|d| &d.path).collect::<Vec<_>>(),
            )
            .field("version", &self.version)
            .field("problems", &self.problems)
            .finish_non_exhaustive()
    }
}

/// Read and parse the spec at `path`, eagerly loading every local file its
/// `$ref`s reach. Bad refs are recorded in [`Spec::problems`], never fatal.
pub fn load_spec(path: &Path) -> Result<Spec, OpenApiError> {
    let io = |source| OpenApiError::Io {
        path: path.to_path_buf(),
        source,
    };
    let source = fs::read(path).map_err(io)?;
    load_spec_bytes(path, source)
}

/// [`load_spec`] for bytes already read from `path`; files its `$ref`s
/// reach are still read relative to `path`.
pub(crate) fn load_spec_bytes(path: &Path, source: Vec<u8>) -> Result<Spec, OpenApiError> {
    let io = |source| OpenApiError::Io {
        path: path.to_path_buf(),
        source,
    };
    let (value, format) = parse(path, &source)?;
    let version = version_of(path, &value)?;
    let canonical = fs::canonicalize(path).map_err(io)?;

    let mut spec = Spec {
        docs: vec![Doc {
            path: canonical.clone(),
            value,
            links: HashMap::new(),
        }],
        paths: HashMap::from([(canonical, DocId(0))]),
        version,
        problems: Vec::new(),
        source,
        format,
    };
    spec.load_linked_files();
    spec.problems = spec.check_refs();
    Ok(spec)
}

impl Spec {
    pub fn version(&self) -> SpecVersion {
        self.version
    }

    pub fn root(&self) -> &Value {
        &self.docs[0].value
    }

    /// Follow `$ref` chains from `v` (located in `doc`), max 32 hops; non-ref values resolve to themselves.
    pub fn resolve<'a>(&'a self, doc: DocId, v: &'a Value) -> Resolved<'a> {
        self.follow(doc, v).unwrap_or_else(Resolved::Broken)
    }

    /// Remote and broken refs found while loading, one item per distinct ref string.
    pub fn problems(&self) -> &[ReportItem] {
        &self.problems
    }

    /// R6: the source bytes for a single-file spec; a bundled JSON otherwise.
    /// A single file that names itself in a `$ref` (`openapi.yaml#/…`) is
    /// bundled too: a copy stored under another name couldn't resolve it.
    pub fn snapshot(&self) -> Snapshot {
        let names_a_file = self.docs[0]
            .links
            .values()
            .any(|l| matches!(l, Link::Doc(_)));
        if self.docs.len() == 1 && !names_a_file {
            return Snapshot {
                bytes: self.source.clone(),
                ext: self.format.ext(),
            };
        }
        let mut root = self.rewrite_for_bundle(DocId(0));
        let files: Map<String, Value> = (1..self.docs.len())
            .map(|n| (n.to_string(), self.rewrite_for_bundle(DocId(n))))
            .collect();
        if let Value::Object(m) = &mut root
            && !files.is_empty()
        {
            m.insert(BUNDLE_KEY.to_string(), Value::Object(files));
        }
        let mut bytes = serde_json::to_vec_pretty(&root).expect("a Value always serializes");
        bytes.push(b'\n');
        Snapshot { bytes, ext: "json" }
    }

    /// Load every file referenced from every document, breadth first in
    /// document order (that order numbers the documents).
    fn load_linked_files(&mut self) {
        let mut failed: HashMap<PathBuf, String> = HashMap::new();
        let mut i = 0;
        while i < self.docs.len() {
            let mut files = Vec::new();
            for_each_ref(&self.docs[i].value, &mut |_, r| {
                let (file, _) = split_ref(r);
                if !file.is_empty() && !files.iter().any(|f| f == file) {
                    files.push(file.to_string());
                }
            });
            for file in files {
                let link = self.link(DocId(i), &file, &mut failed);
                self.docs[i].links.insert(file, link);
            }
            i += 1;
        }
    }

    /// Where `file`, referenced from `from`, points; loads it when new.
    fn link(&mut self, from: DocId, file: &str, failed: &mut HashMap<PathBuf, String>) -> Link {
        let joined = match locate(&self.docs[from.0].path, file) {
            Located::Remote => return Link::Remote,
            Located::Bad(m) => return Link::Broken(m),
            Located::File(p) => p,
        };
        if let Some(&id) = self.paths.get(&joined) {
            return Link::Doc(id);
        }
        let canonical = match fs::canonicalize(&joined) {
            Ok(p) => p,
            Err(e) => return Link::Broken(format!("{}: {e}", joined.display())),
        };
        if let Some(&id) = self.paths.get(&canonical) {
            self.paths.insert(joined, id);
            return Link::Doc(id);
        }
        if let Some(m) = failed.get(&canonical) {
            return Link::Broken(m.clone());
        }
        let parsed = fs::read(&canonical)
            .map_err(|e| format!("{}: {e}", canonical.display()))
            .and_then(|bytes| parse(&canonical, &bytes).map_err(|e| e.to_string()));
        match parsed {
            Ok((value, _)) => {
                let id = DocId(self.docs.len());
                self.docs.push(Doc {
                    path: canonical.clone(),
                    value,
                    links: HashMap::new(),
                });
                self.paths.insert(canonical, id);
                self.paths.insert(joined, id);
                Link::Doc(id)
            }
            Err(m) => {
                failed.insert(canonical, m.clone());
                Link::Broken(m)
            }
        }
    }

    /// Check every `$ref` string of every document once.
    fn check_refs(&self) -> Vec<ReportItem> {
        let mut checked: HashSet<(usize, &str)> = HashSet::new();
        let mut reported: HashSet<&str> = HashSet::new();
        let mut items = Vec::new();
        for (i, doc) in self.docs.iter().enumerate() {
            for_each_ref(&doc.value, &mut |obj, r| {
                if !checked.insert((i, r)) {
                    return;
                }
                let problem = match self.hop(DocId(i), r) {
                    Resolved::Remote(u) => Some((
                        ReportKind::RemoteRef,
                        format!("remote $ref {u} isn't followed"),
                    )),
                    Resolved::Broken(m) => Some((ReportKind::BrokenRef, m)),
                    // A target that is itself a ref is reported on its own,
                    // except when the chain loops or runs too long.
                    Resolved::Found(..) => self
                        .follow(DocId(i), obj)
                        .err()
                        .map(|m| (ReportKind::BrokenRef, m)),
                };
                if let Some((kind, message)) = problem
                    && reported.insert(r)
                {
                    items.push(ReportItem {
                        kind,
                        operation: None,
                        message,
                    });
                }
            });
        }
        items
    }

    /// Follow a chain; `Err` is a cycle or an over-long chain.
    fn follow<'a>(&'a self, mut doc: DocId, mut v: &'a Value) -> Result<Resolved<'a>, String> {
        let Some(first) = ref_of(v) else {
            return Ok(Resolved::Found(doc, v));
        };
        let mut seen: Vec<*const Value> = Vec::new();
        for _ in 0..MAX_HOPS {
            let Some(r) = ref_of(v) else {
                return Ok(Resolved::Found(doc, v));
            };
            if seen.contains(&(v as *const Value)) {
                return Err(format!("cyclic $ref {first}"));
            }
            seen.push(v);
            match self.hop(doc, r) {
                Resolved::Found(d, t) => (doc, v) = (d, t),
                other => return Ok(other),
            }
        }
        match ref_of(v) {
            None => Ok(Resolved::Found(doc, v)),
            Some(_) => Err(format!("$ref {first} takes more than {MAX_HOPS} hops")),
        }
    }

    /// Follow a single `$ref` string `r` found in `doc`.
    fn hop(&self, doc: DocId, r: &str) -> Resolved<'_> {
        let broken = |why: &str| Resolved::Broken(format!("broken $ref {r}: {why}"));
        let (file, fragment) = split_ref(r);
        let target = if file.is_empty() {
            doc
        } else {
            match self.docs[doc.0].links.get(file) {
                Some(Link::Doc(d)) => *d,
                Some(Link::Remote) => return Resolved::Remote(r.to_string()),
                Some(Link::Broken(m)) => return broken(m),
                // A ref that wasn't in the document: match loaded files only.
                None => match locate(&self.docs[doc.0].path, file) {
                    Located::Remote => return Resolved::Remote(r.to_string()),
                    Located::Bad(m) => return broken(&m),
                    Located::File(p) => match self.paths.get(&p) {
                        Some(d) => *d,
                        None => return broken("file not loaded"),
                    },
                },
            }
        };
        let pointer = percent_decode(fragment.unwrap_or(""));
        if !pointer.is_empty() && !pointer.starts_with('/') {
            return broken("only JSON-pointer fragments are supported");
        }
        match self.docs[target.0].value.pointer(&pointer) {
            Some(v) => Resolved::Found(target, v),
            None => broken("no such location"),
        }
    }

    /// A copy of document `doc` with every `$ref` pointing into the bundle.
    fn rewrite_for_bundle(&self, doc: DocId) -> Value {
        let links = &self.docs[doc.0].links;
        let mut value = self.docs[doc.0].value.clone();
        rewrite_refs(&mut value, &|r| {
            let (file, fragment) = split_ref(r);
            let fragment = fragment.unwrap_or("");
            if !fragment.is_empty() && !fragment.starts_with('/') {
                return None;
            }
            let target = if file.is_empty() {
                doc
            } else {
                match links.get(file) {
                    Some(Link::Doc(d)) => *d,
                    // Remote and broken refs stay as written.
                    _ => return None,
                }
            };
            match target {
                DocId(0) if file.is_empty() => None,
                DocId(0) => Some(format!("#{fragment}")),
                DocId(n) => Some(format!("#/{BUNDLE_KEY}/{n}{fragment}")),
            }
        });
        value
    }
}

/// Parse JSON (first non-whitespace byte `{`) or YAML.
fn parse(path: &Path, bytes: &[u8]) -> Result<(Value, Format), OpenApiError> {
    let error = |message| OpenApiError::Parse {
        path: path.to_path_buf(),
        message,
    };
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') {
        let value = serde_json::from_slice(bytes).map_err(|e| error(e.to_string()))?;
        return Ok((value, Format::Json));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| error(format!("not UTF-8: {e}")))?;
    Ok((parse_text(text).map_err(error)?, Format::Yaml))
}

/// YAML with the R1 options: a budget big enough for the GitHub spec and
/// strict booleans (`yes`/`on` stay strings).
fn parse_text(text: &str) -> Result<Value, String> {
    let mut budget = serde_saphyr::Budget::default();
    budget.max_events = 50_000_000;
    budget.max_nodes = 20_000_000;
    budget.max_depth = 256;
    let mut options = serde_saphyr::Options::default();
    options.budget = Some(budget);
    options.strict_booleans = true;
    options.with_snippet = false;
    serde_saphyr::from_str_with_options(text, options).map_err(|e| {
        let message = e.to_string();
        match e.location() {
            Some(l) if !message.contains("line") => format!("line {}: {message}", l.line()),
            _ => message,
        }
    })
}

fn version_of(path: &Path, root: &Value) -> Result<SpecVersion, OpenApiError> {
    let not_openapi = || OpenApiError::NotOpenApi(path.to_path_buf());
    let obj = root.as_object().ok_or_else(not_openapi)?;
    if obj.contains_key("swagger") {
        return Err(OpenApiError::Swagger2);
    }
    let version = match obj.get("openapi").ok_or_else(not_openapi)? {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let mut parts = version.split('.');
    match (parts.next(), parts.next()) {
        (Some("3"), Some("0")) => Ok(SpecVersion::V3_0),
        (Some("3"), Some("1")) => Ok(SpecVersion::V3_1),
        _ => Err(OpenApiError::UnsupportedVersion(version)),
    }
}

enum Located {
    File(PathBuf),
    Remote,
    Bad(String),
}

/// Resolve the file part of a ref against the referencing document's path.
fn locate(from: &Path, file: &str) -> Located {
    let Ok(base) = Url::from_file_path(from) else {
        return Located::Bad(format!("{} is not an absolute path", from.display()));
    };
    let url = match base.join(file) {
        Ok(u) => u,
        Err(e) => return Located::Bad(format!("{file}: {e}")),
    };
    match url.scheme() {
        "http" | "https" => Located::Remote,
        "file" => match url.to_file_path() {
            Ok(p) => Located::File(p),
            Err(()) => Located::Bad(format!("{file} is not a local file")),
        },
        scheme => Located::Bad(format!("unsupported scheme `{scheme}`")),
    }
}

/// `other.yaml#/a/b` → (`other.yaml`, Some(`/a/b`)).
fn split_ref(r: &str) -> (&str, Option<&str>) {
    match r.split_once('#') {
        Some((file, fragment)) => (file, Some(fragment)),
        None => (r, None),
    }
}

fn ref_of(v: &Value) -> Option<&str> {
    v.as_object()?.get("$ref")?.as_str()
}

/// Call `f(object, ref)` for every object with a string `$ref`, in document order.
fn for_each_ref<'a>(v: &'a Value, f: &mut impl FnMut(&'a Value, &'a str)) {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(r)) = m.get("$ref") {
                f(v, r);
            }
            for x in m.values() {
                for_each_ref(x, f);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| for_each_ref(x, f)),
        _ => {}
    }
}

/// Replace every string `$ref` for which `f` gives a new value.
fn rewrite_refs(v: &mut Value, f: &impl Fn(&str) -> Option<String>) {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(r)) = m.get_mut("$ref")
                && let Some(new) = f(r)
            {
                *r = new;
            }
            m.values_mut().for_each(|x| rewrite_refs(x, f));
        }
        Value::Array(a) => a.iter_mut().for_each(|x| rewrite_refs(x, f)),
        _ => {}
    }
}

/// URI fragments may percent-encode pointer characters.
fn percent_decode(s: &str) -> Cow<'_, str> {
    if !s.contains('%') {
        return Cow::Borrowed(s);
    }
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).and_then(|&b| hex(b)),
                bytes.get(i + 2).and_then(|&b| hex(b)),
            )
        {
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}
