//! What a gRPC request can call: the services of its `.proto` files or of
//! its server, whose answer is kept in the collection's `.local/grpc/`,
//! which is never committed.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{ensure_local_ignored, write_atomic_bytes};
use zinne_core::inherit::resolve_effective;
use zinne_core::model::{Auth, Grpc, Method, Request};
use zinne_core::vars::VarContext;
use zinne_runner::{
    GrpcSchema, Iteration, RunInput, fetch_grpc_schema, keep_grpc_schema, known_grpc_schema,
    prepare,
};

pub use zinne_runner::{CallKind, GrpcMethod, GrpcService, grpc_schema_generation};

use crate::graphql::{EndpointError, endpoint};
use crate::history::{collection_secrets, mask_error};
use crate::sent_mask::SentMask;
use crate::workspace::{TabId, Workspace};

/// Where the schemas are kept, under the collection root.
const SCHEMA_DIR: &str = ".local/grpc";

/// A valid method where only the rest of a request matters.
const ANY_METHOD: &str = "zinne.Any/Method";

/// Whether a URL says it is a gRPC one.
pub fn is_grpc_url(url: &str) -> bool {
    let scheme = url.trim_start().split_once("://").map(|(s, _)| s);
    scheme.is_some_and(|s| s.eq_ignore_ascii_case("grpc") || s.eq_ignore_ascii_case("grpcs"))
}

/// Where a request's services are described.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GrpcSource {
    /// The server, asked by reflection.
    Server {
        root: PathBuf,
        /// The URL as sent, without the method.
        base: String,
    },
    Files {
        root: PathBuf,
        protos: Vec<PathBuf>,
        import_paths: Vec<PathBuf>,
    },
}

/// The services a source describes.
#[derive(Clone, Debug)]
pub struct GrpcServices {
    pub schema: Arc<GrpcSchema>,
    /// When the server was asked, in seconds since the Unix epoch; `None`
    /// for files, and for a server this process has asked.
    pub fetched_at: Option<u64>,
}

impl GrpcSource {
    pub fn is_files(&self) -> bool {
        matches!(self, GrpcSource::Files { .. })
    }

    /// The services as far as they are known without asking the server:
    /// `None` when it was never asked. An error is text to show. Reads and
    /// compiles files: call it off the UI thread.
    pub fn load(&self) -> Option<Result<GrpcServices, String>> {
        match self {
            GrpcSource::Files {
                root,
                protos,
                import_paths,
            } => {
                let schema = GrpcSchema::from_files(protos, import_paths, root);
                Some(
                    schema
                        .map(|s| GrpcServices {
                            schema: Arc::new(s),
                            fetched_at: None,
                        })
                        .map_err(|e| e.to_string()),
                )
            }
            GrpcSource::Server { .. } => {
                if let Some(known) = self.known() {
                    return Some(Ok(known));
                }
                let file = self.file()?;
                let schema = GrpcSchema::decode(&fs::read(&file).ok()?).ok()?;
                let at = fs::metadata(&file).and_then(|m| m.modified()).ok();
                Some(Ok(GrpcServices {
                    schema: Arc::new(schema),
                    fetched_at: Some(at.map_or(0, seconds)),
                }))
            }
        }
    }

    /// What the server said to this process, by a fetch or a call.
    pub fn known(&self) -> Option<GrpcServices> {
        let GrpcSource::Server { base, .. } = self else {
            return None;
        };
        Some(GrpcServices {
            schema: known_grpc_schema(base)?,
            fetched_at: None,
        })
    }

    /// The file a server's services are kept in; its name is a hash, as the
    /// URL may hold a secret.
    fn file(&self) -> Option<PathBuf> {
        let GrpcSource::Server { root, base } = self else {
            return None;
        };
        let name = format!("{}.binpb", endpoint(base)?);
        Some(root.join(SCHEMA_DIR).join(name))
    }

    /// Keep `schema` for the next start. Writes a file: call it off the UI
    /// thread.
    pub fn save(&self, schema: &GrpcSchema) -> io::Result<()> {
        let (GrpcSource::Server { root, .. }, Some(file)) = (self, self.file()) else {
            return Ok(());
        };
        ensure_local_ignored(root)?;
        fs::create_dir_all(root.join(SCHEMA_DIR))?;
        write_atomic_bytes(&file, &schema.encode())
    }
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Workspace {
    /// Where the services of the tab's draft are described, in the active
    /// environment. `None` when it isn't a gRPC request.
    pub fn grpc_source(&self, tab: TabId) -> Option<Result<GrpcSource, EndpointError>> {
        let t = self.tab(tab)?;
        if t.draft.method != Method::Grpc {
            return None;
        }
        let open = self.collection(t.collection)?;
        let root = &open.collection.root;
        let vars = VarContext::new(&open.collection, open.active_env.as_deref(), &open.runtime);
        if !t.draft.grpc.protos.is_empty() {
            let mut unresolved = Vec::new();
            let mut paths = |list: &[String]| -> Vec<PathBuf> {
                list.iter()
                    .map(|p| {
                        let done = vars.interpolate(p);
                        unresolved.extend(done.unresolved);
                        root.join(done.text)
                    })
                    .collect()
            };
            let source = GrpcSource::Files {
                root: root.clone(),
                protos: paths(&t.draft.grpc.protos),
                import_paths: paths(&t.draft.grpc.import_paths),
            };
            return Some(match unresolved.is_empty() {
                true => Ok(source),
                false => Err(EndpointError::UnresolvedPath(unresolved)),
            });
        }
        if t.draft.url.trim().is_empty() {
            return Some(Err(EndpointError::NoUrl));
        }
        // Only what makes up the URL.
        let request = Request {
            method: Method::Grpc,
            url: t.draft.url.clone(),
            path_params: t.draft.path_params.clone(),
            auth: Auth::None,
            grpc: Grpc {
                method: ANY_METHOD.into(),
                ..Grpc::default()
            },
            ..Request::default()
        };
        let mut eff = resolve_effective(&open.collection, &t.effective_location(), &request);
        eff.request.headers.clear();
        let prepared = prepare(&eff, &vars, root, &self.settings().http_settings());
        Some(match prepared {
            Ok(p) if !p.unresolved.is_empty() => Err(EndpointError::Unresolved(p.unresolved)),
            Ok(p) => match p.grpc_base() {
                Some(base) if endpoint(base).is_some() => Ok(GrpcSource::Server {
                    root: root.clone(),
                    base: base.to_owned(),
                }),
                _ => Err(EndpointError::Invalid),
            },
            Err(_) => Err(EndpointError::Invalid),
        })
    }

    /// Ask the server of the tab's draft for its services on `rt`, with the
    /// draft's headers, auth and pre-request scripts, in the active
    /// environment; or compile its `.proto` files again. What the scripts
    /// set is dropped, and history doesn't record it.
    ///
    /// A server's answer is kept on disk. An error comes back as masked
    /// text. Aborting the task cancels the fetch. `None` when
    /// [`Workspace::grpc_source`] has no source.
    #[allow(clippy::type_complexity)]
    pub fn fetch_grpc(
        &self,
        tab: TabId,
        rt: &Handle,
    ) -> Option<(GrpcSource, JoinHandle<Result<GrpcServices, String>>)> {
        let source = self.grpc_source(tab)?.ok()?;
        let t = self.tab(tab)?;
        let open = self.collection(t.collection)?;
        let location = t.effective_location();
        let mut request = t.draft.clone();
        request.grpc.method = ANY_METHOD.into();
        let collection = Arc::clone(&open.collection);
        let runtime = open.runtime.clone();
        let engine = Arc::clone(&open.engine);
        let env = open.active_env.clone();
        let defaults = self.settings().http_settings();
        let limits = self.settings().script_limits();
        let browser = self.browser.clone();
        let kept_as = source.clone();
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
            let (result, schema) =
                fetch_grpc_schema(input, &runtime, &engine, &defaults, cancel).await;
            if let Err(e) = result.response {
                let env = env.as_deref();
                let mask = SentMask::compute(&collection, &location, &request, env, &runtime, None)
                    .with_values(&collection_secrets(&collection, env, &runtime))
                    .with_values(&result.secret_values);
                return Err(mask_error(e, &mask).to_string());
            }
            let schema = schema.ok_or("there is no schema")?;
            if let GrpcSource::Server { base, .. } = &kept_as {
                // A script may have sent it elsewhere.
                keep_grpc_schema(base, Arc::clone(&schema));
            }
            let to_save = Arc::clone(&schema);
            // Without it, the server is asked again next time.
            let _ = tokio::task::spawn_blocking(move || kept_as.save(&to_save)).await;
            Ok(GrpcServices {
                schema,
                fetched_at: None,
            })
        });
        Some((source, join))
    }
}

#[cfg(test)]
mod tests {
    use super::is_grpc_url;

    #[test]
    fn grpc_urls() {
        assert!(is_grpc_url("grpc://h") && is_grpc_url(" GRPCS://h"));
        assert!(!is_grpc_url("http://h") && !is_grpc_url("grpc:/") && !is_grpc_url("{{u}}"));
    }
}
