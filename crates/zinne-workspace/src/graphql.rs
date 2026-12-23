//! Fetching a GraphQL endpoint's schema, or reading it from a file, and keeping it in the collection's
//! `.local/graphql/`, which is never committed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;
use zinne_core::collection::{ensure_local_ignored, write_atomic};
use zinne_core::graphql_schema::{
    INTROSPECTION_OPERATION, INTROSPECTION_QUERY, Schema, SchemaError,
};
use zinne_core::inherit::resolve_effective;
use zinne_core::model::{Auth, Body, GraphQl, Method, Request, Scripts};
use zinne_core::vars::VarContext;
use zinne_graphql::parse_sdl;
use zinne_runner::{Iteration, RunInput, prepare, run_without_post};

use crate::history::{collection_secrets, mask_error};
use crate::sent_mask::SentMask;
use crate::workspace::{TabId, Workspace};

/// Where the schemas are kept, under the collection root.
pub(crate) const SCHEMA_DIR: &str = ".local/graphql";

/// Changes when a cached file can no longer be read; older ones are ignored.
const CACHE_VERSION: u32 = 1;

/// A schema file larger than this isn't read.
const MAX_FILE: u64 = 64 * 1024 * 1024;

/// The longest server message shown.
const MAX_MESSAGE: usize = 300;

/// An endpoint of a collection: its URL as sent, without the query.
/// Environments and requests with the same endpoint share a schema.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SchemaKey {
    root: PathBuf,
    /// A hash, as the URL may hold a secret.
    endpoint: String,
}

impl SchemaKey {
    fn file(&self) -> PathBuf {
        self.root
            .join(SCHEMA_DIR)
            .join(format!("{}.json", self.endpoint))
    }

    /// The schema kept on disk; `None` when there is none, or it can't be
    /// read. One that came from a file is read from it again, if that still
    /// works. Reads and parses files: call it off the UI thread.
    pub fn load(&self) -> Option<CachedSchema> {
        let file: CacheFile = serde_json::from_slice(&fs::read(self.file()).ok()?).ok()?;
        if file.version != CACHE_VERSION {
            return None;
        }
        let kept = file.cached;
        let current = kept.file.as_deref().and_then(|f| read_file(f).ok());
        Some(match current {
            Some(schema) => CachedSchema { schema, ..kept },
            None => kept,
        })
    }

    /// Use the schema in `path` for this endpoint: GraphQL's own language,
    /// or an introspection result as JSON. An error is text to show. Reads
    /// and writes files: call it off the UI thread.
    pub fn use_file(&self, path: &Path) -> Result<FetchedSchema, String> {
        let cached = CachedSchema {
            fetched_at: now(),
            file: Some(path.to_path_buf()),
            schema: read_file(path)?,
        };
        Ok(self.keep(cached))
    }

    fn keep(&self, cached: CachedSchema) -> FetchedSchema {
        let save_error = self.save(&cached).err().map(|e| e.to_string());
        FetchedSchema { cached, save_error }
    }

    fn save(&self, cached: &CachedSchema) -> io::Result<()> {
        ensure_local_ignored(&self.root)?;
        let text = serde_json::to_string(&CacheFileRef {
            version: CACHE_VERSION,
            cached,
        })?;
        let file = self.file();
        fs::create_dir_all(self.root.join(SCHEMA_DIR))?;
        write_atomic(&file, &text)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CachedSchema {
    /// Seconds since the Unix epoch.
    pub fetched_at: u64,
    /// The file it was read from; `None` when the endpoint sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    pub schema: Schema,
}

#[derive(Deserialize)]
struct CacheFile {
    version: u32,
    #[serde(flatten)]
    cached: CachedSchema,
}

#[derive(Serialize)]
struct CacheFileRef<'a> {
    version: u32,
    #[serde(flatten)]
    cached: &'a CachedSchema,
}

/// A schema just fetched.
#[derive(Debug)]
pub struct FetchedSchema {
    pub cached: CachedSchema,
    /// Why it couldn't be kept on disk.
    pub save_error: Option<String>,
}

/// Why a request has no endpoint to fetch a schema from, or no files to read
/// one from.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EndpointError {
    #[error("Enter a URL to fetch its schema")]
    NoUrl,
    #[error("The URL has unresolved variables: {}", .0.join(", "))]
    Unresolved(Vec<String>),
    #[error("The URL isn't valid")]
    Invalid,
    /// In a path of a `.proto` file or import folder.
    #[error("The paths have unresolved variables: {}", .0.join(", "))]
    UnresolvedPath(Vec<String>),
}

impl Workspace {
    /// The endpoint the tab's draft is sent to in the active environment.
    /// `None` when its body isn't GraphQL.
    pub fn schema_key(&self, tab: TabId) -> Option<Result<SchemaKey, EndpointError>> {
        let t = self.tab(tab)?;
        if !matches!(t.draft.body, Body::GraphQl(_)) {
            return None;
        }
        let open = self.collection(t.collection)?;
        if t.draft.url.trim().is_empty() {
            return Some(Err(EndpointError::NoUrl));
        }
        // Only what makes up the URL.
        // As a WebSocket, which takes an `http` and a `ws` URL alike.
        let request = Request {
            method: Method::WebSocket,
            url: t.draft.url.clone(),
            path_params: t.draft.path_params.clone(),
            auth: Auth::None,
            ..Request::default()
        };
        let mut eff = resolve_effective(&open.collection, &t.effective_location(), &request);
        eff.request.headers.clear();
        let vars = VarContext::new(&open.collection, open.active_env.as_deref(), &open.runtime);
        let root = &open.collection.root;
        let prepared = prepare(&eff, &vars, root, &self.settings().http_settings());
        Some(match prepared {
            Ok(p) if !p.unresolved.is_empty() => Err(EndpointError::Unresolved(p.unresolved)),
            Ok(p) => endpoint(&p.request.url)
                .map(|endpoint| SchemaKey {
                    root: root.clone(),
                    endpoint,
                })
                .ok_or(EndpointError::Invalid),
            Err(_) => Err(EndpointError::Invalid),
        })
    }

    /// Sends the introspection query on `rt` as the tab's draft would be
    /// sent: its URL, headers, auth and pre-request scripts, in the active
    /// environment. Post-response scripts, asserts and captures don't run,
    /// what the scripts set is dropped, and history doesn't record it.
    ///
    /// The schema is kept on disk under the returned key. An error comes
    /// back as masked text. Aborting the task cancels the send. `None` when
    /// [`Workspace::schema_key`] has no key.
    #[allow(clippy::type_complexity)]
    pub fn fetch_schema(
        &self,
        tab: TabId,
        rt: &Handle,
    ) -> Option<(SchemaKey, JoinHandle<Result<FetchedSchema, String>>)> {
        let key = self.schema_key(tab)?.ok()?;
        let t = self.tab(tab)?;
        let open = self.collection(t.collection)?;
        let location = t.effective_location();
        let request = introspection_request(&t.draft);
        let collection = Arc::clone(&open.collection);
        let runtime = open.runtime.clone();
        let engine = Arc::clone(&open.engine);
        let env = open.active_env.clone();
        let defaults = self.settings().http_settings();
        let limits = self.settings().script_limits();
        let browser = self.browser.clone();
        let saved_as = key.clone();
        let join = rt.spawn(async move {
            let cancel = CancellationToken::new();
            // Stops a running script too when this task is aborted.
            let _guard = cancel.clone().drop_guard();
            let input = RunInput {
                collection: &collection,
                location: &location,
                request: &request,
                env: env.as_deref(),
                limits,
                data: None,
                iteration: Iteration::default(),
                browser,
            };
            let result = run_without_post(input, &runtime, &engine, &defaults, cancel).await;
            let work = move || {
                let env = env.as_deref();
                let mask = SentMask::compute(&collection, &location, &request, env, &runtime, None)
                    .with_values(&collection_secrets(&collection, env, &runtime))
                    .with_values(&result.secret_values);
                let response = result
                    .response
                    .map_err(|e| mask_error(e, &mask).to_string())?;
                let schema = Schema::from_response(&response.body).map_err(|e| {
                    let answer = format!("{} {}", response.status, response.reason);
                    let text = match e {
                        SchemaError::NotGraphQl => format!("{e} ({})", answer.trim()),
                        _ => e.to_string(),
                    };
                    shorten(mask.text(&text))
                })?;
                let cached = CachedSchema {
                    fetched_at: now(),
                    file: None,
                    schema,
                };
                Ok(saved_as.keep(cached))
            };
            // A large schema takes a while to parse and write.
            tokio::task::spawn_blocking(work)
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Some((key, join))
    }
}

/// Seconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn read_file(path: &Path) -> Result<Schema, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_FILE {
        return Err("the file is too large to be a schema".into());
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let text = text.trim_start_matches('\u{feff}');
    if text.trim_start().starts_with('{') {
        return Schema::from_response(text.as_bytes()).map_err(|e| match e {
            SchemaError::NotGraphQl => "the JSON isn't an introspection result".into(),
            _ => e.to_string(),
        });
    }
    parse_sdl(text).map_err(|e| e.to_string())
}

/// `draft` with the introspection query in place of its own.
fn introspection_request(draft: &Request) -> Request {
    Request {
        method: Method::Post,
        body: Body::GraphQl(Box::new(GraphQl {
            query: INTROSPECTION_QUERY.into(),
            variables: String::new(),
            operation: INTROSPECTION_OPERATION.into(),
            connection: String::new(),
        })),
        asserts: Vec::new(),
        captures: Vec::new(),
        scripts: Scripts {
            pre: draft.scripts.pre.clone(),
            post: String::new(),
        },
        ..draft.clone()
    }
}

/// What an endpoint's file is named after: a hash of the URL without its
/// query, fragment and credentials.
pub(crate) fn endpoint(url: &str) -> Option<String> {
    let mut url = Url::parse(url).ok()?;
    url.host_str()?;
    // The same endpoint, however it is reached.
    match url.scheme() {
        "ws" => url.set_scheme("http").ok()?,
        "wss" => url.set_scheme("https").ok()?,
        _ => {}
    }
    url.set_query(None);
    url.set_fragment(None);
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    let hash = Sha256::digest(url.as_str().as_bytes());
    Some(hash[..16].iter().map(|b| format!("{b:02x}")).collect())
}

fn shorten(text: String) -> String {
    match text.char_indices().nth(MAX_MESSAGE) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}
