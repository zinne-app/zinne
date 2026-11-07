//! The OAuth 2.0 token status and controls of a tab, for the auth editor.
//! Everything resolves the tab's current draft (unsaved edits included) in
//! the collection's active environment, as a send would.

use std::sync::Arc;

use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::inherit::resolve_effective;
use zinne_core::model::{Auth, OAuth2};
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::VarContext;
use zinne_runner::{
    BrowserOpener, RunError, TokenStatus, clear_token, fetch_new_token, token_status,
};

use crate::history::{collection_secrets, mask_error};
use crate::sent_mask::SentMask;
use crate::workspace::{TabId, Workspace};

/// What a tab's OAuth 2.0 operations run from.
struct Snapshot {
    collection: Arc<Collection>,
    runtime: RuntimeVars,
    env: Option<String>,
    oauth: OAuth2,
}

impl Workspace {
    /// Sets the opener used to show an authorization URL to the user, for
    /// Send, collection runs and Get new token.
    pub fn set_browser_opener(&mut self, opener: BrowserOpener) {
        self.browser = Some(opener);
    }

    fn oauth_snapshot(&self, tab: TabId) -> Option<Snapshot> {
        let t = self.tab(tab)?;
        let open = self.collection(t.collection)?;
        let location: RelPath = t.effective_location();
        let Auth::OAuth2(oauth) = resolve_effective(&open.collection, &location, &t.draft)
            .request
            .auth
        else {
            return None;
        };
        Some(Snapshot {
            collection: Arc::clone(&open.collection),
            runtime: open.runtime.clone(),
            env: open.active_env.clone(),
            oauth,
        })
    }

    /// The token state of the tab's effective OAuth 2.0 settings (own or
    /// inherited, unsaved edits included) in the active environment; `None`
    /// when its auth isn't OAuth 2.0.
    pub fn oauth_status(&self, tab: TabId) -> Option<TokenStatus> {
        let s = self.oauth_snapshot(tab)?;
        let vars = VarContext::new(&s.collection, s.env.as_deref(), &s.runtime);
        Some(token_status(&s.oauth, &vars))
    }

    /// Drops the cached access and refresh token of the tab's OAuth 2.0
    /// settings.
    pub fn oauth_clear(&self, tab: TabId) {
        if let Some(s) = self.oauth_snapshot(tab) {
            let vars = VarContext::new(&s.collection, s.env.as_deref(), &s.runtime);
            clear_token(&s.oauth, &vars);
        }
    }

    /// Runs the grant now on `rt`, ignoring cached tokens; `None` when the
    /// tab has no OAuth 2.0 auth. An error comes back masked as a failed
    /// Send's is: the secrets the fetch sent, the secret variables the
    /// settings use, and every environment's secret values.
    pub fn oauth_fetch(
        &self,
        tab: TabId,
        rt: &Handle,
    ) -> Option<JoinHandle<Result<TokenStatus, RunError>>> {
        let s = self.oauth_snapshot(tab)?;
        let t = self.tab(tab)?;
        let engine = Arc::clone(&self.collection(t.collection)?.engine);
        let mask = SentMask::compute(
            &s.collection,
            &t.effective_location(),
            &t.draft,
            s.env.as_deref(),
            &s.runtime,
            None,
        )
        .with_values(&collection_secrets(
            &s.collection,
            s.env.as_deref(),
            &s.runtime,
        ));
        let defaults = self.settings().http_settings();
        let browser = self.browser.clone();
        Some(rt.spawn(async move {
            let vars = VarContext::new(&s.collection, s.env.as_deref(), &s.runtime);
            fetch_new_token(
                &s.oauth,
                &vars,
                &engine,
                &defaults,
                browser,
                CancellationToken::new(),
            )
            .await
            .map_err(|e| mask_error(e, &mask))
        }))
    }
}
