//! Layout C: a top bar (tab strip, environment slot), a hideable sidebar next
//! to the main area, and the request editor with the response dock on the
//! right or at the bottom, or for a runner tab the runner view (with its own
//! detached dock). It also handles saving, opening collections and
//! quitting (see `dialogs.rs`), and shows the conflict banner of a tab whose
//! file changed on disk.

use gpui_kit::component::IconName;
use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, h_resizable,
    resizable_panel, v_flex, v_resizable,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    WeakEntity, Window, div, px,
};
use zinne_core::collection::RelPath;
use zinne_openapi::ApplySummary;
use zinne_postman::EnvImportSummary;
use zinne_workspace::commands::CommandId;
use zinne_workspace::disk::Resolution;
use zinne_workspace::env_edit::EnvEdit;
use zinne_workspace::runner::RunnerState;
use zinne_workspace::settings::{DockSide, Settings, ThemeChoice};
use zinne_workspace::workspace::{CollectionId, Conflict, RunState, TabId, WorkspaceError};

use crate::actions::{
    BackToLatest, Cancel, ClearAllHistory, ClearCookies, ClearRequestHistory, ClearRuntimeValues,
    CloseTab, CommandPalette, CopyAsCurl, DeleteEnvironment, Disconnect, DuplicateEnvironment,
    EditEnvironment, FindRequest, FocusUrl, ImportOpenApi, ImportPostmanCollection,
    ImportPostmanEnvironment, NewCollection, NewEnvironment, NewRequest, NewRequestFromCurl,
    NextTab, OpenAsDraft, OpenCollection, PrevTab, Quit, ReloadFromDisk, RenameEnvironment,
    RevealInSidebar, RunCollection, RunFolder, Save, SaveAs, Send, ShowConsole, ShowCookies,
    ShowRequestHistory, SwitchEnvironment, ThemeFrappe, ThemeLatte, ThemeMacchiato, ThemeMocha,
    ThemeSystem, ToggleDockSide, ToggleHistory, ToggleSidebar, ToggleWordWrap, UpdateFromOpenApi,
};
use crate::cookies::{CookiesView, clear_cookies};
use crate::curl::{CurlDialog, copy_as_curl};
use crate::dialogs::{PendingQuit, SaveAsDialog, finish_quit, open_quit_dialog};
use crate::env::editor::EnvEditor;
use crate::env::preview::env_preview;
use crate::env::switcher::EnvSwitcher;
use crate::env::{current_collection, env_target};
use crate::finder::Finder;
use crate::history::entry::HistoryEntryView;
use crate::history::panel::{HistoryPanel, confirm_clear_all};
use crate::model::{ModelEvent, WorkspaceModel, parent_of};
use crate::new_collection::NewCollectionDialog;
use crate::openapi::{ImportDialog, ReadingSpec, SyncView, prepare, updated_message};
use crate::palette::{Palette, PaletteSources};
use crate::postman::{
    EnvImportDialog, PostmanImportDialog, ReadingPostman, ReadingPostmanEnv, env_imported_message,
};
use crate::report::ReportView;
use crate::request::header::{crumbs, request_header};
use crate::request::url_bar::UrlBar;
use crate::request::{RequestEditor, TabBar, cycle_tab};
use crate::response::ResponseDock;
use crate::runner::RunnerView;
use crate::sidebar::{RowKey, Sidebar};
use crate::sidebar_footer::SidebarFooter;
use crate::theme::apply_theme;
use crate::ui::buttons::icon_button;
use crate::ui::dialog::{error_note, info_note};
use crate::ui::empty::{EmptyHint, action_row, empty_state};
use crate::ui::segmented::{segment, segmented};

const SIDEBAR_WIDTH: f32 = 240.;
/// The History panel's height under the sidebar's tree.
/// How many recent collections the empty state lists.
const RECENT_SHOWN: usize = 5;
/// The width of the empty state's list of ways to start.
const EMPTY_ACTIONS_WIDTH: f32 = 320.;

/// The window's root view, inside gpui-kit's `Root`.
pub struct Shell {
    model: Entity<WorkspaceModel>,
    sidebar: Entity<Sidebar>,
    sidebar_footer: Entity<SidebarFooter>,
    tab_bar: Entity<TabBar>,
    url_bar: Entity<UrlBar>,
    request_editor: Entity<RequestEditor>,
    history_entry: Entity<HistoryEntryView>,
    history_panel: Entity<HistoryPanel>,
    response_dock: Entity<ResponseDock>,
    /// Shown in place of the editor and dock for any runner tab.
    runner_view: Entity<RunnerView>,
    env_switcher: Entity<EnvSwitcher>,
    finder: Option<WeakEntity<Finder>>,
    palette: Option<WeakEntity<Palette>>,
    env_editor: Option<WeakEntity<EnvEditor>>,
    cookies: Option<WeakEntity<CookiesView>>,
    save_as: Option<WeakEntity<SaveAsDialog>>,
    curl_dialog: Option<WeakEntity<CurlDialog>>,
    import_dialog: Option<WeakEntity<ImportDialog>>,
    new_collection_dialog: Option<WeakEntity<NewCollectionDialog>>,
    postman_dialog: Option<WeakEntity<PostmanImportDialog>>,
    env_import_dialog: Option<WeakEntity<EnvImportDialog>>,
    report_view: Option<WeakEntity<ReportView>>,
    sync_view: Option<WeakEntity<SyncView>>,
    /// Save All was picked on quit: the saves still running.
    pending_quit: Option<PendingQuit>,
    /// The unsaved-changes prompt is showing.
    quit_prompt_open: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    /// Applies the theme from settings and keeps following the system
    /// appearance while the choice is `System`.
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        apply_theme(model.read(cx).ws.settings().theme, window, cx);
        let sidebar = cx.new(|cx| Sidebar::new(model.clone(), window, cx));
        let sidebar_footer = cx.new(|cx| SidebarFooter::new(model.clone(), cx));
        let tab_bar = cx.new(|cx| TabBar::new(model.clone(), focus.clone(), window, cx));
        let url_bar = cx.new(|cx| UrlBar::new(model.clone(), window, cx));
        let request_editor = cx.new(|cx| RequestEditor::new(model.clone(), window, cx));
        let history_entry = cx.new(|cx| HistoryEntryView::new(model.clone(), cx));
        let history_panel = cx.new(|cx| HistoryPanel::new(model.clone(), cx));
        let settings = model.read(cx).ws.settings();
        if settings.history_visible && settings.sidebar_visible {
            // Remembered as shown: the file is first read once the window has
            // drawn, so it stays out of the cold start.
            let panel = history_panel.clone();
            window.on_next_frame(move |_, cx| {
                panel.update(cx, |p, cx| p.set_visible(true, cx));
            });
        }
        let response_dock = cx.new(|cx| ResponseDock::new(model.clone(), window, cx));
        let runner_view = cx.new(|cx| RunnerView::new(model.clone(), window, cx));
        let env_switcher = cx.new(|cx| EnvSwitcher::new(model.clone(), window, cx));
        let subscriptions = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.subscribe_in(&model, window, |this, _, event, window, cx| match event {
                ModelEvent::SaveFinished { tab, result } => {
                    this.save_finished(*tab, result, window, cx)
                }
                ModelEvent::OpenApiApplied { collection, result } => {
                    this.openapi_applied(*collection, result, window, cx)
                }
                ModelEvent::PostmanEnvImported { collection, result } => {
                    this.postman_env_imported(*collection, result, window, cx)
                }
                _ => {}
            }),
            // A tab awaited by Save All that closes before its save starts
            // never reports one.
            cx.observe_in(&model, window, |this, model, window, cx| {
                let ws = &model.read(cx).ws;
                let outcome = this
                    .pending_quit
                    .as_mut()
                    .and_then(|p| p.forget_closed(|t| ws.tab(t).is_some()));
                if let Some(all_saved) = outcome {
                    this.quit_saves_done(all_saved, window, cx);
                }
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                let choice = this.model.read(cx).ws.settings().theme;
                apply_theme(choice, window, cx);
            }),
        ];
        model.update(cx, |m, cx| m.watch_collections(cx));
        // The close button asks about unsaved changes like Quit does.
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |shell, cx| {
                if shell.model.read(cx).quitting() {
                    return true;
                }
                shell.request_quit(window, cx);
                false
            })
            .unwrap_or(true)
        });
        Shell {
            model,
            sidebar,
            sidebar_footer,
            tab_bar,
            url_bar,
            request_editor,
            history_entry,
            history_panel,
            response_dock,
            runner_view,
            env_switcher,
            finder: None,
            palette: None,
            env_editor: None,
            cookies: None,
            save_as: None,
            curl_dialog: None,
            import_dialog: None,
            new_collection_dialog: None,
            postman_dialog: None,
            env_import_dialog: None,
            report_view: None,
            sync_view: None,
            pending_quit: None,
            quit_prompt_open: false,
            focus,
            _subscriptions: subscriptions,
        }
    }

    pub fn sidebar(&self) -> &Entity<Sidebar> {
        &self.sidebar
    }

    pub fn url_bar(&self) -> &Entity<UrlBar> {
        &self.url_bar
    }

    pub fn request_editor(&self) -> &Entity<RequestEditor> {
        &self.request_editor
    }

    pub fn history_entry(&self) -> &Entity<HistoryEntryView> {
        &self.history_entry
    }

    pub fn history_panel(&self) -> &Entity<HistoryPanel> {
        &self.history_panel
    }

    pub fn response_dock(&self) -> &Entity<ResponseDock> {
        &self.response_dock
    }

    pub fn runner_view(&self) -> &Entity<RunnerView> {
        &self.runner_view
    }

    pub fn env_switcher(&self) -> &Entity<EnvSwitcher> {
        &self.env_switcher
    }

    /// The open variables editor, if any.
    pub fn env_editor(&self) -> Option<Entity<EnvEditor>> {
        self.env_editor.as_ref()?.upgrade()
    }

    /// The open cookies dialog, if any.
    pub fn cookies(&self) -> Option<Entity<CookiesView>> {
        self.cookies.as_ref()?.upgrade()
    }

    /// The open Save As dialog, if any.
    pub fn save_as_dialog(&self) -> Option<Entity<SaveAsDialog>> {
        self.save_as.as_ref()?.upgrade()
    }

    /// The open "New Request from cURL…" dialog, if any.
    pub fn curl_dialog(&self) -> Option<Entity<CurlDialog>> {
        self.curl_dialog.as_ref()?.upgrade()
    }

    /// The open "Import OpenAPI…" dialog, if any.
    pub fn import_dialog(&self) -> Option<Entity<ImportDialog>> {
        self.import_dialog.as_ref()?.upgrade()
    }

    /// The open "New Collection…" dialog, if any.
    pub fn new_collection_dialog(&self) -> Option<Entity<NewCollectionDialog>> {
        self.new_collection_dialog.as_ref()?.upgrade()
    }

    /// The open "Import Postman Collection…" dialog, if any.
    pub fn postman_import_dialog(&self) -> Option<Entity<PostmanImportDialog>> {
        self.postman_dialog.as_ref()?.upgrade()
    }

    /// The open "Import Postman Environment…" dialog, if any.
    pub fn postman_env_dialog(&self) -> Option<Entity<EnvImportDialog>> {
        self.env_import_dialog.as_ref()?.upgrade()
    }

    /// The open import report, if any.
    pub fn report_view(&self) -> Option<Entity<ReportView>> {
        self.report_view.as_ref()?.upgrade()
    }

    /// The open "Update from OpenAPI…" screen, if any.
    pub fn sync_view(&self) -> Option<Entity<SyncView>> {
        self.sync_view.as_ref()?.upgrade()
    }

    pub(crate) fn set_report_view(&mut self, view: &Entity<ReportView>) {
        self.report_view = Some(view.downgrade());
    }

    /// The open request finder, if any.
    pub fn finder(&self) -> Option<Entity<Finder>> {
        self.finder.as_ref()?.upgrade()
    }

    /// The open command palette, if any.
    pub fn palette(&self) -> Option<Entity<Palette>> {
        self.palette.as_ref()?.upgrade()
    }

    fn find_request(&mut self, _: &FindRequest, window: &mut Window, cx: &mut Context<Self>) {
        let finder = Finder::open(self.model.clone(), self.focus.clone(), window, cx);
        self.finder = Some(finder.downgrade());
    }

    fn command_palette(&mut self, _: &CommandPalette, window: &mut Window, cx: &mut Context<Self>) {
        let palette = Palette::open(
            PaletteSources {
                model: self.model.clone(),
                sidebar: self.sidebar.clone(),
                dock: self.response_dock.clone(),
                entry: self.history_entry.clone(),
                env_editor: self.env_editor(),
            },
            self.focus.clone(),
            self.history_panel.read(cx).is_focused(window, cx),
            window,
            cx,
        );
        self.palette = Some(palette.downgrade());
    }

    fn switch_environment(
        &mut self,
        _: &SwitchEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if current_collection(&self.model.read(cx).ws).is_some() {
            self.env_switcher
                .update(cx, |switcher, cx| switcher.open(window, cx));
        }
    }

    fn edit_environment(
        &mut self,
        _: &EditEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = EnvEditor::open(self.model.clone(), window, cx);
        self.env_editor = editor.map(|e| e.downgrade());
    }

    /// Opens the Environments dialog with its name field open for a new
    /// environment.
    fn new_environment(&mut self, _: &NewEnvironment, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_environment(&EditEnvironment, window, cx);
        if let Some(editor) = self.env_editor() {
            editor.update(cx, |editor, cx| editor.start_add(window, cx));
        }
    }

    /// Runs `op` on the environment Rename, Duplicate and Delete Environment
    /// act on, in the Environments dialog, opening it first if it isn't
    /// open (on the active environment). The dialog shows any failure.
    fn on_env_target(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        op: impl FnOnce(&mut EnvEditor, &str, &mut Window, &mut Context<EnvEditor>),
    ) {
        let editor = self.env_editor();
        let Some(env) = env_target(&self.model.read(cx).ws, editor.as_ref().map(|e| e.read(cx)))
        else {
            return;
        };
        let editor = match editor {
            Some(editor) => editor,
            None => {
                self.edit_environment(&EditEnvironment, window, cx);
                let Some(editor) = self.env_editor() else {
                    return;
                };
                editor
            }
        };
        editor.update(cx, |editor, cx| op(editor, &env, window, cx));
    }

    /// Clears the runtime values of the current collection's active
    /// environment, or its collection-wide ones under "No environment".
    fn clear_runtime_values(
        &mut self,
        _: &ClearRuntimeValues,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            let Some(c) = current_collection(&m.ws) else {
                return;
            };
            let env = m.ws.collection(c).and_then(|o| o.active_env.clone());
            m.queue_env_edit(c, EnvEdit::ClearRuntime { env }, cx);
        });
    }

    fn show_console(&mut self, _: &ShowConsole, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        let dock = if self.is_runner(tab, cx) {
            self.runner_view.read(cx).dock().clone()
        } else {
            self.response_dock.clone()
        };
        dock.update(cx, |dock, cx| dock.show_console(window, cx));
    }

    fn show_request_history(
        &mut self,
        _: &ShowRequestHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.read(cx).ws.active_tab().is_none() {
            return;
        }
        self.response_dock
            .update(cx, |dock, cx| dock.show_history(window, cx));
    }

    fn clear_request_history(
        &mut self,
        _: &ClearRequestHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // On a History panel row it clears that row's request.
        if self.history_panel.read(cx).is_focused(window, cx) {
            self.history_panel.update(cx, |p, cx| p.clear_selected(cx));
            return;
        }
        self.response_dock
            .update(cx, |dock, cx| dock.clear_history(cx));
    }

    fn open_as_draft(&mut self, _: &OpenAsDraft, _: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        if self.is_read_only(tab, cx) {
            self.model.update(cx, |m, cx| m.open_as_draft(tab, cx));
        }
    }

    /// Whether `tab` is a collection-runner tab, which has nothing to save.
    fn is_runner(&self, tab: TabId, cx: &App) -> bool {
        self.model
            .read(cx)
            .ws
            .tab(tab)
            .is_some_and(|t| t.runner.is_some())
    }

    /// Whether `tab` is a read-only history tab.
    fn is_read_only(&self, tab: TabId, cx: &App) -> bool {
        self.model
            .read(cx)
            .ws
            .tab(tab)
            .is_some_and(|t| t.history_entry.is_some())
    }

    fn back_to_latest(&mut self, _: &BackToLatest, _: &mut Window, cx: &mut Context<Self>) {
        self.response_dock
            .update(cx, |dock, cx| dock.back_to_latest(cx));
    }

    fn show_cookies(&mut self, _: &ShowCookies, window: &mut Window, cx: &mut Context<Self>) {
        let view = CookiesView::open(self.model.clone(), window, cx);
        self.cookies = view.map(|v| v.downgrade());
    }

    fn clear_cookies(&mut self, _: &ClearCookies, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            clear_cookies(&m.ws);
            cx.notify();
        });
    }

    fn active_tab(&self, cx: &App) -> Option<TabId> {
        self.model.read(cx).ws.active_tab()
    }

    /// ⌘N outside the sidebar: an unsaved draft in the current collection.
    fn new_request(&mut self, _: &NewRequest, _: &mut Window, cx: &mut Context<Self>) {
        let opened = self.model.update(cx, |m, cx| {
            let c = current_collection(&m.ws)?;
            m.ws.new_draft(c);
            cx.notify();
            Some(())
        });
        if opened.is_none() {
            cx.propagate();
        }
    }

    fn new_request_from_curl(
        &mut self,
        _: &NewRequestFromCurl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match CurlDialog::open(self.model.clone(), window, cx) {
            Some(dialog) => self.curl_dialog = Some(dialog.downgrade()),
            None => cx.propagate(),
        }
    }

    /// Show the active request in the sidebar: the sidebar comes back if
    /// hidden, the row's folders unfold, and the row is selected and focused.
    /// A draft has no row, so nothing happens.
    fn reveal_in_sidebar(
        &mut self,
        _: &RevealInSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab(cx) else {
            return cx.propagate();
        };
        let ws = &self.model.read(cx).ws;
        let Some((collection, path)) = ws
            .tab(tab)
            .filter(|t| t.runner.is_none() && t.history_entry.is_none())
            .and_then(|t| Some((t.collection, t.location.clone()?)))
        else {
            return;
        };
        self.show_row(RowKey::Node { collection, path }, window, cx);
    }

    /// Show `key`'s row: the left column comes back on Collections if needed,
    /// the row's folders unfold, and the row is selected and focused, so it
    /// takes keys right away.
    pub fn show_row(&mut self, key: RowKey, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.model.read(cx).ws.settings();
        if !settings.sidebar_visible || settings.history_visible {
            self.show_left_view(false, window, cx);
        }
        self.sidebar.update(cx, |sb, cx| sb.select(key, cx));
        self.sidebar.focus_handle(cx).focus(window, cx);
    }

    /// Copy the active tab's request as a cURL command, asking once per
    /// session before copying secret values.
    fn copy_as_curl(&mut self, _: &CopyAsCurl, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab(cx) {
            Some(tab) if self.is_read_only(tab, cx) || self.is_runner(tab, cx) => {}
            Some(tab) => copy_as_curl(&self.model, tab, window, cx),
            None => cx.propagate(),
        }
    }

    /// Save the active tab; a draft without a file asks where first.
    fn save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return cx.propagate();
        };
        if self.is_read_only(tab, cx) || self.is_runner(tab, cx) {
            return;
        }
        let ws = &self.model.read(cx).ws;
        if ws.tab(tab).is_some_and(|t| t.location.is_none()) {
            return self.open_save_as(tab, window, cx);
        }
        self.model.update(cx, |m, cx| m.queue_save(tab, cx));
    }

    fn save_as(&mut self, _: &SaveAs, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab(cx) {
            Some(tab) if self.is_read_only(tab, cx) || self.is_runner(tab, cx) => {}
            Some(tab) => self.open_save_as(tab, window, cx),
            None => cx.propagate(),
        }
    }

    fn open_save_as(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = SaveAsDialog::open(self.model.clone(), tab, window, cx);
        self.save_as = dialog.map(|d| d.downgrade());
    }

    fn resolve(&mut self, tab: TabId, how: Resolution, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            // Fails only for a tab that is gone.
            m.ws.resolve_conflict(tab, how).ok();
            cx.notify();
        });
    }

    fn reload_from_disk(&mut self, _: &ReloadFromDisk, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.reload_all(cx));
    }

    /// Ask for one path (`what` names it in an error), then hand it to `then`.
    fn pick_path(
        &mut self,
        options: PathPromptOptions,
        what: &'static str,
        then: impl FnOnce(&mut Shell, PathBuf, &mut Window, &mut Context<Shell>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pick_paths(
            options,
            what,
            move |shell, paths, window, cx| {
                if let Some(path) = paths.into_iter().next() {
                    then(shell, path, window, cx);
                }
            },
            window,
            cx,
        );
    }

    /// Ask for paths (several when `options.multiple`; `what` names one in
    /// an error), then hand them to `then`, unless none were picked.
    fn pick_paths(
        &mut self,
        options: PathPromptOptions,
        what: &'static str,
        then: impl FnOnce(&mut Shell, Vec<PathBuf>, &mut Window, &mut Context<Shell>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(e)) => {
                    let note = error_note(format!("Couldn't ask for a {what}: {e}"));
                    cx.update(|window, cx| window.push_notification(note, cx))
                        .ok();
                    return;
                }
                // Cancelled.
                _ => return,
            };
            if !paths.is_empty() {
                this.update_in(cx, |shell, window, cx| then(shell, paths, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Ask for a name and a folder, then create an empty collection there.
    fn new_collection(&mut self, _: &NewCollection, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = NewCollectionDialog::open(self.model.clone(), window, cx);
        self.new_collection_dialog = Some(dialog.downgrade());
    }

    /// Ask for a directory, then open it as a collection.
    fn open_collection(&mut self, _: &OpenCollection, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Collection".into()),
        };
        self.pick_path(options, "folder", Shell::open_root, window, cx);
    }

    /// Ask for a spec file, then import it.
    fn import_openapi(&mut self, _: &ImportOpenApi, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import OpenAPI".into()),
        };
        self.pick_path(options, "file", Shell::import_openapi_from, window, cx);
    }

    /// Import the spec at `spec`: read and generate it off the UI thread,
    /// then open the import dialog; a spec that can't be imported becomes
    /// an error notification.
    pub fn import_openapi_from(
        &mut self,
        spec: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prepared = prepare(spec, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let prepared = prepared.await;
            this.update_in(cx, |shell, window, cx| {
                window.remove_notification::<ReadingSpec>(cx);
                match prepared {
                    Ok(plan) => {
                        let me = cx.entity().downgrade();
                        let dialog = ImportDialog::open(plan, shell.model.clone(), me, window, cx);
                        shell.import_dialog = Some(dialog.downgrade());
                    }
                    Err(e) => {
                        let note = error_note(format!("Couldn't import: {e}"));
                        window.push_notification(note, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Ask for a Postman collection file, then import it.
    fn import_postman_collection(
        &mut self,
        _: &ImportPostmanCollection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import Postman Collection".into()),
        };
        self.pick_path(options, "file", Shell::import_postman_from, window, cx);
    }

    /// Import the Postman collection at `file`: read and map it off the UI
    /// thread, then open the import dialog; a file that can't be imported
    /// (a v1 collection, not Postman) becomes an error notification.
    pub fn import_postman_from(
        &mut self,
        file: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prepared = crate::postman::prepare(file, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let prepared = prepared.await;
            this.update_in(cx, |shell, window, cx| {
                window.remove_notification::<ReadingPostman>(cx);
                match prepared {
                    Ok(import) => {
                        let me = cx.entity().downgrade();
                        let model = shell.model.clone();
                        let dialog = PostmanImportDialog::open(import, model, me, window, cx);
                        shell.postman_dialog = Some(dialog.downgrade());
                    }
                    Err(e) => {
                        let note = error_note(format!("Couldn't import: {e}"));
                        window.push_notification(note, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Ask for Postman environment and globals files, then import them into
    /// an open collection.
    fn import_postman_environment(
        &mut self,
        _: &ImportPostmanEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if current_collection(&self.model.read(cx).ws).is_none() {
            return cx.propagate();
        }
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import Postman Environment".into()),
        };
        self.pick_paths(options, "file", Shell::import_postman_env_from, window, cx);
    }

    /// Import the Postman environment and globals files `paths`: read and
    /// map them off the UI thread, then open the environment import dialog;
    /// files that can't be imported (a collection, not Postman) become an
    /// error notification.
    pub fn import_postman_env_from(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prepared = crate::postman::prepare_env(paths, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let prepared = prepared.await;
            this.update_in(cx, |shell, window, cx| {
                window.remove_notification::<ReadingPostmanEnv>(cx);
                let message = match prepared {
                    Ok(plan) => {
                        let model = shell.model.clone();
                        match EnvImportDialog::open(plan, model, window, cx) {
                            Some(dialog) => {
                                shell.env_import_dialog = Some(dialog.downgrade());
                                return;
                            }
                            None => "Open a collection to import environments into".to_string(),
                        }
                    }
                    Err(e) => format!("Couldn't import: {e}"),
                };
                window.push_notification(error_note(message), cx);
            })
            .ok();
        })
        .detach();
    }

    /// A queued environment import finished. Success (stale included: its
    /// writes landed) says what was imported and shows the report when it
    /// has entries; a failure becomes an error notification.
    fn postman_env_imported(
        &mut self,
        collection: CollectionId,
        result: &Result<EnvImportSummary, WorkspaceError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let summary = match result {
            Ok(summary) | Err(WorkspaceError::StaleEnvImport(summary)) => summary,
            // The generic text says to redo an edit; here the import is
            // what to redo.
            Err(WorkspaceError::ChangedOnDisk(path)) => {
                let note = error_note(format!(
                    "Couldn't import environments: {} changed on disk; reloaded — try the import again",
                    path.as_str()
                ));
                return window.push_notification(note, cx);
            }
            Err(e) => {
                let note = error_note(format!("Couldn't import environments: {e}"));
                return window.push_notification(note, cx);
            }
        };
        let name = self
            .model
            .read(cx)
            .ws
            .collection(collection)
            .map(|o| o.collection.meta.name.clone())
            .unwrap_or_default();
        let note = info_note(env_imported_message(summary, &name));
        window.push_notification(note, cx);
        if !summary.report.is_empty() {
            let view = ReportView::open(
                self.model.clone(),
                collection,
                summary.report.clone(),
                window,
                cx,
            );
            self.set_report_view(&view);
        }
    }

    /// Open the sync screen of the current collection at its source step.
    fn update_from_openapi(
        &mut self,
        _: &UpdateFromOpenApi,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = &self.model.read(cx).ws;
        let Some(c) = current_collection(ws).filter(|c| !ws.openapi_sources(*c).is_empty()) else {
            return cx.propagate();
        };
        let view = SyncView::open(self.model.clone(), c, window, cx);
        self.sync_view = Some(view.downgrade());
    }

    /// Preview syncing collection `c`'s source `name` against `spec`, as the
    /// source step's Preview does, opening the sync screen when it isn't
    /// open for `c`.
    pub fn preview_openapi(
        &mut self,
        c: CollectionId,
        name: &str,
        spec: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = match self.sync_view().filter(|v| v.read(cx).collection() == c) {
            Some(view) => view,
            None => {
                let view = SyncView::open(self.model.clone(), c, window, cx);
                self.sync_view = Some(view.downgrade());
                view
            }
        };
        view.update(cx, |v, cx| {
            v.set_source_and_spec(name, spec, window, cx);
            v.preview(cx);
        });
    }

    /// An Apply finished. Success (stale included: its writes landed, R14)
    /// closes the sync screen that started it and says what was written;
    /// a failure shows in that screen, or as a notification without one.
    fn openapi_applied(
        &mut self,
        collection: CollectionId,
        result: &Result<ApplySummary, WorkspaceError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self
            .sync_view()
            .filter(|v| v.read(cx).is_applying(collection));
        match result {
            Ok(summary) | Err(WorkspaceError::StaleApply(summary)) => {
                if view.is_some() {
                    window.close_dialog(cx);
                }
                window.push_notification(info_note(updated_message(summary)), cx);
            }
            Err(e) => match view {
                Some(view) => view.update(cx, |v, cx| v.apply_failed(e, cx)),
                None => {
                    let note = error_note(format!("Couldn't update from OpenAPI: {e}"));
                    window.push_notification(note, cx);
                }
            },
        }
    }

    /// Open the collection at `root` off the UI thread; failures become
    /// notifications.
    fn open_root(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let shown = root.display().to_string();
        let open = self
            .model
            .update(cx, |m, cx| m.open_in_background(root, cx));
        cx.spawn_in(window, async move |_, cx| {
            let message = match open.await {
                Ok(Some(_)) => return,
                Ok(None) => format!("Couldn't open {shown}: not a directory"),
                Err(e) => e.to_string(),
            };
            cx.update(|window, cx| window.push_notification(error_note(message), cx))
                .ok();
        })
        .detach();
    }

    fn quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        self.request_quit(window, cx);
    }

    /// Quit, asking first when tabs have unsaved changes.
    /// Nothing happens while the prompt shows. Asked again while Save All is
    /// under way (a save stuck behind a slow disk, say), the prompt opens
    /// again and its answer replaces Save All's: Discard quits at once.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).quitting() || self.quit_prompt_open {
            return;
        }
        self.pending_quit = None;
        let dirty = self.model.read(cx).ws.dirty_tabs().len();
        if dirty == 0 {
            return finish_quit(&self.model, cx);
        }
        self.quit_prompt_open = true;
        let save_all = cx.entity().downgrade();
        let closed = save_all.clone();
        let model = self.model.clone();
        open_quit_dialog(
            dirty,
            move |window, cx| {
                save_all
                    .update(cx, |shell, cx| shell.save_all_then_quit(window, cx))
                    .ok();
            },
            move |_, cx| finish_quit(&model, cx),
            move |cx| {
                closed
                    .update(cx, |shell, _| shell.quit_prompt_open = false)
                    .ok();
            },
            window,
            cx,
        );
    }

    /// Save every tab with unsaved changes, then quit once all went through.
    /// An unsaved draft has no file yet: Save As opens for it instead, and
    /// the app stays open.
    fn save_all_then_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_prompt_open = false;
        let ws = &self.model.read(cx).ws;
        let (located, drafts): (Vec<TabId>, Vec<TabId>) = ws
            .dirty_tabs()
            .into_iter()
            .partition(|t| ws.tab(*t).is_some_and(|t| t.location.is_some()));
        self.pending_quit = (drafts.is_empty() && !located.is_empty())
            .then(|| PendingQuit::new(located.iter().copied()));
        self.model.update(cx, |m, cx| {
            for tab in &located {
                m.queue_save(*tab, cx);
            }
        });
        if let Some(&draft) = drafts.first() {
            self.model.update(cx, |m, cx| {
                m.ws.activate_tab(draft);
                cx.notify();
            });
            // The quit prompt is still closing; open Save As after it.
            let this = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                this.update(cx, |shell, cx| shell.open_save_as(draft, window, cx))
                    .ok();
            });
        } else if located.is_empty() {
            finish_quit(&self.model, cx);
        }
    }

    fn save_finished(
        &mut self,
        tab: TabId,
        result: &Result<(), WorkspaceError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outcome = self
            .pending_quit
            .as_mut()
            .and_then(|p| p.finished(tab, result));
        if let Some(all_saved) = outcome {
            self.quit_saves_done(all_saved, window, cx);
        }
    }

    /// Save All's saves are over. Quit if they all went through and nothing
    /// was edited meanwhile; ask again if something was.
    fn quit_saves_done(&mut self, all_saved: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_quit = None;
        if all_saved {
            self.request_quit(window, cx);
        }
    }

    /// Sends the active request, or runs the active runner tab's folder.
    fn send(&mut self, _: &Send, _: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab(cx) {
            Some(tab) if self.is_read_only(tab, cx) => {}
            Some(tab) if self.model.read(cx).ws.runner(tab).is_some() => {
                self.model.update(cx, |m, cx| m.run_collection(tab, cx))
            }
            Some(tab) => self.model.update(cx, |m, cx| m.send(tab, cx)),
            None => cx.propagate(),
        }
    }

    /// Closes the active tab's WebSocket.
    fn disconnect(&mut self, _: &Disconnect, _: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab(cx) {
            Some(tab) => self.model.update(cx, |m, cx| m.disconnect(tab, cx)),
            None => cx.propagate(),
        }
    }

    /// Cancels the active tab's run (a runner tab's collection run, else a
    /// request's); with nothing running, Escape goes on.
    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let Some(tab) = self.active_tab(cx) else {
            return cx.propagate();
        };
        if let Some(runner) = ws.runner(tab) {
            if matches!(runner.state, RunnerState::Running { .. }) {
                self.model
                    .update(cx, |m, cx| m.cancel_collection_run(tab, cx));
            } else {
                cx.propagate();
            }
            return;
        }
        if ws
            .tab(tab)
            .is_some_and(|t| matches!(t.run, RunState::Running { .. }))
        {
            self.model.update(cx, |m, cx| {
                // An open event stream keeps what arrived.
                if m.ws.tab(tab).is_some_and(|t| t.ws.is_connected()) {
                    m.ws.ws_disconnect(tab);
                } else {
                    m.ws.cancel_run(tab);
                }
                cx.notify();
            });
        } else {
            cx.propagate();
        }
    }

    /// Run Collection outside the sidebar's selection: the current
    /// collection's root.
    fn run_collection(&mut self, _: &RunCollection, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            if let Some(c) = current_collection(&m.ws) {
                m.open_runner(c, RelPath::root(), cx);
            }
        });
    }

    /// Run Folder outside the sidebar's selection: the folder of the active
    /// request tab's file.
    fn run_folder(&mut self, _: &RunFolder, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            let target =
                m.ws.active_tab()
                    .and_then(|t| m.ws.tab(t))
                    .filter(|t| t.runner.is_none())
                    .and_then(|t| Some((t.collection, parent_of(t.location.as_ref()?))));
            if let Some((c, folder)) = target {
                m.open_runner(c, folder, cx);
            }
        });
    }

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab(cx) {
            Some(tab) => self
                .tab_bar
                .update(cx, |bar, cx| bar.close_tab(tab, window, cx)),
            None => cx.propagate(),
        }
    }

    fn step_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            cycle_tab(&mut m.ws, delta);
            cx.notify();
        });
    }

    fn focus_url(&mut self, _: &FocusUrl, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_tab(cx)
            .is_some_and(|t| !self.is_read_only(t, cx) && !self.is_runner(t, cx))
        {
            self.url_bar.update(cx, |bar, cx| bar.focus_url(window, cx));
        }
    }

    /// Change the settings, then save them off the UI thread, reporting a
    /// failed save as a notification.
    fn update_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Settings),
    ) {
        let save = self.model.update(cx, |m, cx| {
            edit(m.ws.settings_mut());
            cx.notify();
            m.save_settings(cx)
        });
        cx.spawn_in(window, async move |_, cx| {
            if let Err(e) = save.await {
                let note = error_note(format!("Couldn't save settings: {e}"));
                cx.update(|window, cx| window.push_notification(note, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.update_settings(window, cx, |s| s.theme = choice);
        apply_theme(choice, window, cx);
    }

    /// Whether the left column's footer holds the focus, as its menus leave it.
    fn footer_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.sidebar_footer
            .focus_handle(cx)
            .contains_focused(window, cx)
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, window: &mut Window, cx: &mut Context<Self>) {
        // Hiding the focused sidebar (or the footer under it, which a footer
        // menu leaves focused) would leave nothing focused, and the shell's
        // keys would stop working.
        if self.sidebar.focus_handle(cx).contains_focused(window, cx)
            || self.history_panel.read(cx).is_focused(window, cx)
            || self.footer_has_focus(window, cx)
        {
            self.focus.focus(window, cx);
        }
        let settings = self.model.read(cx).ws.settings();
        let show = !settings.sidebar_visible;
        let recent = settings.history_visible;
        self.history_panel
            .update(cx, |p, cx| p.set_visible(show && recent, cx));
        self.update_settings(window, cx, |s| s.sidebar_visible = show);
    }

    /// Wrap long lines in every response body, or scroll them sideways; the
    /// choice is saved.
    fn toggle_word_wrap(
        &mut self,
        _: &ToggleWordWrap,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wrap = !self.model.read(cx).ws.settings().wrap_response;
        self.update_settings(window, cx, |s| s.wrap_response = wrap);
    }

    /// Switch the left column between the collection tree and Recent. With
    /// the column hidden, show it on Recent.
    fn toggle_history(&mut self, _: &ToggleHistory, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.model.read(cx).ws.settings();
        let show = !settings.sidebar_visible || !settings.history_visible;
        self.show_left_view(show, window, cx);
    }

    /// Show Recent (`recent`) or the collection tree in the left column,
    /// showing the column if hidden. Recent takes the focus; leaving it hands
    /// the focus back to the active tab's editor.
    fn show_left_view(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.history_panel
            .update(cx, |p, cx| p.set_visible(show, cx));
        if show {
            self.history_panel.focus_handle(cx).focus(window, cx);
        } else if self.history_panel.read(cx).is_focused(window, cx)
            || self.footer_has_focus(window, cx)
        {
            match self.active_tab(cx).filter(|&t| !self.is_read_only(t, cx)) {
                Some(t) if self.is_runner(t, cx) => {
                    self.runner_view.focus_handle(cx).focus(window, cx)
                }
                Some(_) => self.url_bar.update(cx, |bar, cx| bar.focus_url(window, cx)),
                None => self.focus.focus(window, cx),
            }
        }
        self.update_settings(window, cx, |s| {
            s.history_visible = show;
            s.sidebar_visible = true;
        });
    }

    fn clear_all_history(
        &mut self,
        _: &ClearAllHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        confirm_clear_all(self.model.clone(), window, cx);
    }

    fn toggle_dock_side(
        &mut self,
        _: &ToggleDockSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(window, cx, |s| {
            s.dock = match s.dock {
                DockSide::Right => DockSide::Bottom,
                DockSide::Bottom => DockSide::Right,
            }
        });
    }

    /// The button beside the environment switcher: the active environment's
    /// values, and the ways to edit them.
    fn render_env_more(&self, cx: &App) -> impl IntoElement {
        let has_collection = !self.model.read(cx).ws.collections().is_empty();
        let (model, focus) = (self.model.clone(), self.focus.clone());
        icon_button("env-more", IconName::Ellipsis, "Environment Details")
            .disabled(!has_collection)
            .dropdown_menu(move |menu, _, cx| {
                let ws = &model.read(cx).ws;
                let Some(preview) = current_collection(ws)
                    .and_then(|c| ws.collection(c))
                    .map(env_preview)
                else {
                    return menu;
                };
                let mut menu = menu.action_context(focus.clone()).label(preview.title);
                for var in preview.vars {
                    let runtime = if var.runtime { "  · runtime" } else { "" };
                    menu = menu.label(format!("{}  {}{runtime}", var.name, var.shown));
                }
                if preview.more > 0 {
                    menu = menu.label(format!("… and {} more", preview.more));
                }
                menu.separator()
                    .menu("Edit Environments…", Box::new(EditEnvironment))
                    .menu("New Environment…", Box::new(NewEnvironment))
                    .menu_with_disabled(
                        "Clear Runtime Values",
                        Box::new(ClearRuntimeValues),
                        !preview.has_runtime,
                    )
            })
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .h(px(36.))
            .flex_none()
            .bg(theme.title_bar)
            .border_b_1()
            .border_color(theme.title_bar_border)
            .child(
                div()
                    .id("tab-bar")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.tab_bar.clone()),
            )
            .child(
                div()
                    .id("env-switcher")
                    .test_support()
                    .w(px(200.))
                    .flex_none()
                    .pl_2()
                    .child(self.env_switcher.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .pl_1()
                    .pr_2()
                    .child(self.render_env_more(cx)),
            )
    }

    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let ws = &self.model.read(cx).ws;
        let Some(active) = ws.active_tab() else {
            return self.render_empty(cx);
        };
        if ws.runner(active).is_some() {
            // The runner view has its own detached dock.
            return self.runner_view.clone().into_any_element();
        }
        let deleted = ws
            .tab(active)
            .and_then(|t| t.conflict.as_ref())
            .map(|c| matches!(c, Conflict::Deleted));
        let dock_side = ws.settings().dock;
        let read_only = ws.tab(active).is_some_and(|t| t.history_entry.is_some());
        let header = crumbs(ws, active).zip(ws.tab(active).map(|t| t.collection));
        let header =
            header.map(|(crumbs, c)| request_header(crumbs, c, cx.entity().downgrade(), cx));
        let banner = deleted.map(|deleted| conflict_banner(active, deleted, cx));
        let editor = if read_only {
            div()
                .id("request-editor")
                .key_context("RequestTab")
                .test_support()
                .size_full()
                .child(self.history_entry.clone())
                .into_any_element()
        } else {
            v_flex()
                .id("request-editor")
                .key_context("RequestTab")
                .test_support()
                .size_full()
                .children(banner)
                .children(header)
                .child(self.url_bar.clone())
                .child(div().flex_1().min_h_0().child(self.request_editor.clone()))
                .into_any_element()
        };
        let dock = div()
            .id("response-dock")
            .test_support()
            .size_full()
            .child(self.response_dock.clone());
        match dock_side {
            DockSide::Right => h_resizable("editor-dock")
                .child(resizable_panel().child(editor))
                .child(resizable_panel().child(dock))
                .into_any_element(),
            DockSide::Bottom => v_resizable("editor-dock")
                .child(resizable_panel().child(editor))
                .child(resizable_panel().child(dock))
                .into_any_element(),
        }
    }
}

impl Shell {
    /// No request open; with no collection open either, the recent
    /// collections to reopen.
    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let ws = &self.model.read(cx).ws;
        let has_collection = !ws.collections().is_empty();
        let recent: Vec<PathBuf> = if has_collection {
            Vec::new()
        } else {
            let recent = &ws.settings().recent_collections;
            recent.iter().take(RECENT_SHOWN).cloned().collect()
        };
        let starts: &[(&'static str, CommandId)] = if has_collection {
            &[
                ("New Request", CommandId::NewRequest),
                ("Find Request", CommandId::FindRequest),
                ("New Request From cURL…", CommandId::NewRequestFromCurl),
                ("Import OpenAPI…", CommandId::ImportOpenApi),
                (
                    "Import Postman Collection…",
                    CommandId::ImportPostmanCollection,
                ),
                ("Run Collection…", CommandId::RunCollection),
            ]
        } else {
            &[
                ("Open Collection…", CommandId::OpenCollection),
                ("New Collection…", CommandId::NewCollection),
            ]
        };
        let actions = v_flex()
            .id("empty-actions")
            .test_support()
            .gap_0p5()
            .children(starts.iter().enumerate().map(|(ix, (label, command))| {
                action_row(("empty-action", ix), label, *command, cx)
            }));
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let rows =
            recent.into_iter().enumerate().map(|(ix, root)| {
                let shown: SharedString = root.display().to_string().into();
                div()
                    .id(("recent", ix))
                    .aria_label(shown.clone())
                    .test_support()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(shown)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_root(root.clone(), window, cx)
                    }))
            });
        let rows: Vec<_> = rows.collect();
        let recent = (!rows.is_empty()).then(|| {
            v_flex()
                .gap_1()
                .child(div().px_2().text_color(muted).child("Recent collections"))
                .children(rows)
        });
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .child(div().w_full().h(px(120.)).child(no_request(cx)))
            .child(
                v_flex()
                    .w(px(EMPTY_ACTIONS_WIDTH))
                    .max_w_full()
                    .gap_4()
                    .child(actions)
                    .children(recent),
            )
            .into_any_element()
    }
}

/// Above the editor of a tab whose file changed or went away on disk.
fn conflict_banner(tab: TabId, deleted: bool, cx: &mut Context<Shell>) -> impl IntoElement {
    let (text, other_id, other_label) = if deleted {
        ("This file was deleted on disk.", "conflict-close", "Close")
    } else {
        ("This file changed on disk.", "conflict-take", "Take Disk")
    };
    let theme = cx.theme();
    let button = |id: &'static str, label: &'static str, how: Resolution, primary: bool| {
        let button = Button::new(SharedString::from(format!("{id}-button")))
            .small()
            .label(label)
            .on_click(cx.listener(move |this, _, _, cx| this.resolve(tab, how, cx)));
        div()
            .id(id)
            .aria_label(label)
            .test_support()
            .child(if primary { button.primary() } else { button })
    };
    h_flex()
        .flex_none()
        .gap_2()
        .px_3()
        .py_1()
        .bg(theme.warning.opacity(0.15))
        .border_b_1()
        .border_color(theme.warning)
        .child(
            div()
                .id("conflict-banner")
                .aria_label(text)
                .test_support()
                .flex_1()
                .child(text),
        )
        .child(button(
            "conflict-keep",
            "Keep Mine",
            Resolution::KeepMine,
            true,
        ))
        .child(button(other_id, other_label, Resolution::TakeDisk, false))
}

/// The editor's empty state: no request open.
fn no_request(cx: &App) -> AnyElement {
    empty_state(
        "empty-request",
        IconName::Plus,
        "No request open",
        Some(EmptyHint::Key {
            before: "Press",
            command: CommandId::NewRequest,
            after: " to create one",
        }),
        cx,
    )
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (has_collection, history_opened) = {
            let ws = &self.model.read(cx).ws;
            (
                !ws.collections().is_empty(),
                ws.history().is_some_and(|h| h.opened()),
            )
        };
        crate::startup::shell_rendered(has_collection, history_opened, cx);
        let (sidebar_visible, history_visible) = {
            let settings = self.model.read(cx).ws.settings();
            (settings.sidebar_visible, settings.history_visible)
        };
        let view = if history_visible {
            self.history_panel.clone().into_any_element()
        } else {
            self.sidebar.clone().into_any_element()
        };
        let switcher = segmented("left-view", cx)
            .child(
                segment("left-view-collections", "Collections", !history_visible, cx)
                    .flex_1()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.show_left_view(false, window, cx)),
                    ),
            )
            .child(
                segment("left-view-recent", "Recent", history_visible, cx)
                    .flex_1()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.show_left_view(true, window, cx)),
                    ),
            );
        let left = v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(div().flex_none().p_1p5().child(switcher))
            .child(div().flex_1().min_h_0().child(view))
            .child(self.sidebar_footer.clone());
        let theme = cx.theme();
        let (background, foreground) = (theme.background, theme.foreground);
        v_flex()
            .id("shell")
            .key_context("Workspace")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .text_color(foreground)
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_history))
            .on_action(cx.listener(Self::toggle_word_wrap))
            .on_action(cx.listener(Self::clear_all_history))
            .on_action(cx.listener(Self::toggle_dock_side))
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::disconnect))
            .on_action(cx.listener(Self::run_collection))
            .on_action(cx.listener(Self::run_folder))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.step_tab(-1, cx)))
            .on_action(cx.listener(Self::focus_url))
            .on_action(cx.listener(Self::find_request))
            .on_action(cx.listener(Self::command_palette))
            .on_action(cx.listener(Self::switch_environment))
            .on_action(cx.listener(Self::edit_environment))
            .on_action(cx.listener(Self::new_environment))
            .on_action(cx.listener(|this, _: &RenameEnvironment, window, cx| {
                this.on_env_target(window, cx, EnvEditor::start_rename)
            }))
            .on_action(cx.listener(|this, _: &DuplicateEnvironment, window, cx| {
                this.on_env_target(window, cx, EnvEditor::start_duplicate)
            }))
            .on_action(cx.listener(|this, _: &DeleteEnvironment, window, cx| {
                this.on_env_target(window, cx, EnvEditor::confirm_delete)
            }))
            .on_action(cx.listener(Self::clear_runtime_values))
            .on_action(cx.listener(Self::show_console))
            .on_action(cx.listener(Self::show_request_history))
            .on_action(cx.listener(Self::clear_request_history))
            .on_action(cx.listener(Self::back_to_latest))
            .on_action(cx.listener(Self::open_as_draft))
            .on_action(cx.listener(Self::show_cookies))
            .on_action(cx.listener(Self::clear_cookies))
            .on_action(cx.listener(Self::new_request))
            .on_action(cx.listener(Self::new_request_from_curl))
            .on_action(cx.listener(Self::copy_as_curl))
            .on_action(cx.listener(Self::reveal_in_sidebar))
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(Self::new_collection))
            .on_action(cx.listener(Self::open_collection))
            .on_action(cx.listener(Self::import_openapi))
            .on_action(cx.listener(Self::import_postman_collection))
            .on_action(cx.listener(Self::import_postman_environment))
            .on_action(cx.listener(Self::update_from_openapi))
            .on_action(cx.listener(Self::reload_from_disk))
            .on_action(cx.listener(Self::quit))
            .on_action(cx.listener(|this, _: &ThemeSystem, window, cx| {
                this.set_theme(ThemeChoice::System, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ThemeLatte, window, cx| {
                this.set_theme(ThemeChoice::Latte, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ThemeFrappe, window, cx| {
                this.set_theme(ThemeChoice::Frappe, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ThemeMacchiato, window, cx| {
                this.set_theme(ThemeChoice::Macchiato, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ThemeMocha, window, cx| {
                this.set_theme(ThemeChoice::Mocha, window, cx)
            }))
            .child(self.render_top_bar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("main")
                        .child(
                            resizable_panel()
                                .size(px(SIDEBAR_WIDTH))
                                .visible(sidebar_visible)
                                .child(left),
                        )
                        .child(resizable_panel().child(self.render_main(cx))),
                ),
            )
    }
}
