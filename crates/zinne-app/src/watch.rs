//! The disk watcher: each open collection is polled every second. The scan
//! runs off the UI thread; a change queues a reload through the model's
//! disk-op queue, so it never overlaps a write. Every reload scans before it
//! loads, and that scan becomes the new baseline, so our own writes cause one
//! reload (which changes nothing for clean tabs) and no more. A load that
//! fails keeps the old baseline, so it is tried again at every poll.

use std::time::Duration;

use gpui_kit::{AppContext as _, AsyncApp, Context, WeakEntity};
use zinne_workspace::disk::DiskSnapshot;
use zinne_workspace::workspace::CollectionId;

use crate::model::WorkspaceModel;

const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// What the watcher knows about one collection.
pub(crate) struct Watch {
    /// The disk as of the last reload, or the first scan.
    baseline: Option<DiskSnapshot>,
    /// A reload the watcher queued has not loaded yet.
    reload_queued: bool,
}

impl WorkspaceModel {
    /// Start polling every open collection that isn't polled yet. A poll
    /// ends when its collection closes. Its first scan is the baseline;
    /// [`WorkspaceModel::open_in_background`] passes the scan it took before
    /// loading instead (see [`WorkspaceModel::watch_loaded`]).
    pub fn watch_collections(&mut self, cx: &mut Context<Self>) {
        let new: Vec<CollectionId> = self
            .ws
            .collections()
            .iter()
            .map(|o| o.id)
            .filter(|c| !self.watches.contains_key(c))
            .collect();
        for c in new {
            self.start_watch(c, None, cx);
        }
    }

    /// Start polling `c`, just loaded from the disk as `snapshot`: the first
    /// poll reloads it if the disk changed since. No-op when `c` is polled.
    pub(crate) fn watch_loaded(
        &mut self,
        c: CollectionId,
        snapshot: DiskSnapshot,
        cx: &mut Context<Self>,
    ) {
        if !self.watches.contains_key(&c) {
            self.start_watch(c, Some(snapshot), cx);
        }
    }

    fn start_watch(
        &mut self,
        c: CollectionId,
        baseline: Option<DiskSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let watch = Watch {
            baseline,
            reload_queued: false,
        };
        self.watches.insert(c, watch);
        cx.spawn(async move |this, cx| poll(this, c, cx).await)
            .detach();
    }

    /// Reload every open collection from disk now (Reload From Disk).
    pub fn reload_all(&mut self, cx: &mut Context<Self>) {
        let all: Vec<CollectionId> = self.ws.collections().iter().map(|o| o.id).collect();
        for c in all {
            self.queue_reload(c, Vec::new(), cx);
        }
    }

    /// A scan of `c` landed. Returns whether to keep polling.
    fn scanned(&mut self, c: CollectionId, snapshot: DiskSnapshot, cx: &mut Context<Self>) -> bool {
        if self.ws.collection(c).is_none() {
            self.watches.remove(&c);
            return false;
        }
        let Some(watch) = self.watches.get_mut(&c) else {
            return false;
        };
        match &watch.baseline {
            None => watch.baseline = Some(snapshot),
            Some(baseline) if !watch.reload_queued && baseline.changed(&snapshot) => {
                watch.reload_queued = true;
                self.queue_reload(c, Vec::new(), cx);
            }
            Some(_) => {}
        }
        true
    }

    /// A reload of `c` is over. `snapshot` is the disk it loaded, the new
    /// baseline; `None` keeps the old one, so the next poll reloads again.
    pub(crate) fn reloaded(&mut self, c: CollectionId, snapshot: Option<DiskSnapshot>) {
        if let Some(watch) = self.watches.get_mut(&c) {
            if let Some(snapshot) = snapshot {
                watch.baseline = Some(snapshot);
            }
            watch.reload_queued = false;
        }
    }
}

/// Scan `c` off the UI thread, now and then every [`POLL_INTERVAL`], until it
/// closes or the model goes away.
async fn poll(this: WeakEntity<WorkspaceModel>, c: CollectionId, cx: &mut AsyncApp) {
    loop {
        let root = this.update(cx, |m, _| {
            let root = m.ws.collection(c).map(|o| o.collection.root.clone());
            if root.is_none() {
                m.watches.remove(&c);
            }
            root
        });
        let Ok(Some(root)) = root else {
            break;
        };
        let snapshot = cx
            .background_spawn(async move { DiskSnapshot::scan(&root) })
            .await;
        if !this
            .update(cx, |m, cx| m.scanned(c, snapshot, cx))
            .unwrap_or(false)
        {
            break;
        }
        cx.background_executor().timer(POLL_INTERVAL).await;
    }
}
