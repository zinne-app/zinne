//! ⌘⇧P: a modal listing every command with its key. Enter runs the
//! highlighted command; commands that don't apply right now are disabled.

use std::cell::Cell;

use gpui_kit::base::actions::Cancel;
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, WindowExt as _, h_flex};
use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, Keystroke, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, WeakEntity,
    Window, div,
};
use zinne_workspace::commands::{COMMANDS, CommandId, CommandInfo, match_commands};
use zinne_workspace::runner::RunnerState;
use zinne_workspace::workspace::{RunState, Workspace};

use crate::actions::{action_for, default_key};
use crate::env::editor::EnvEditor;
use crate::env::{current_collection, env_target};
use crate::finder::bold_text;
use crate::history::entry::HistoryEntryView;
use crate::model::WorkspaceModel;
use crate::response::ResponseDock;
use crate::sidebar::{RowKey, RowKind, Sidebar};
use crate::ui::dialog::DialogSize;

/// What the visible sidebar has selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Selected {
    /// Nothing, or the sidebar is hidden.
    #[default]
    Nothing,
    /// A collection root or one of its problem rows.
    Collection,
    Folder,
    Request,
}

/// What a command can act on right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Situation {
    pub has_collection: bool,
    pub has_tab: bool,
    /// The active tab's request is running.
    pub running: bool,
    pub selected: Selected,
    /// The active tab is a saved request's (not a draft, a runner or a
    /// history entry).
    pub request_tab: bool,
    /// The current collection (the active tab's, else the first open one)
    /// has an `[[openapi]]` source.
    pub has_openapi: bool,
    /// The active tab's dock is showing an older send.
    pub viewing_send: bool,
    /// The active tab is a read-only history tab.
    pub read_only: bool,
    /// The active tab is a collection-runner tab: it has no request to
    /// save, copy, edit or keep history for.
    pub runner_tab: bool,
    /// Focus was in the History panel's list when the palette opened.
    pub history_row: bool,
    /// The active tab has an open WebSocket.
    pub connected: bool,
    /// The active read-only history tab's collection folder was found gone
    /// (the once-made check its Open as draft button uses).
    pub folder_gone: bool,
    /// The environment Rename, Duplicate and Delete Environment act on; see
    /// `env::env_target`.
    pub env_target: Option<String>,
}

impl Situation {
    /// `editor` is the open Environments dialog, if any.
    pub fn of(
        ws: &Workspace,
        sidebar: &Sidebar,
        editor: Option<&EnvEditor>,
        viewing_send: bool,
    ) -> Self {
        let active = ws.active_tab().and_then(|t| ws.tab(t));
        let row = sidebar
            .selected()
            .filter(|_| ws.settings().tree_visible())
            .and_then(|key| sidebar.rows().iter().find(|r| &r.key == key));
        let selected = match row.map(|r| (&r.key, &r.kind)) {
            Some((RowKey::Node { path, .. }, kind)) if !path.is_root() => match kind {
                RowKind::Request { .. } => Selected::Request,
                _ => Selected::Folder,
            },
            Some((RowKey::Node { .. }, _)) => Selected::Collection,
            Some((RowKey::Draft, _)) | None => Selected::Nothing,
        };
        Situation {
            has_collection: !ws.collections().is_empty(),
            has_tab: active.is_some(),
            running: active.is_some_and(|t| {
                matches!(t.run, RunState::Running { .. })
                    || t.runner
                        .as_ref()
                        .is_some_and(|r| matches!(r.state, RunnerState::Running { .. }))
            }),
            selected,
            request_tab: active.is_some_and(|t| {
                t.runner.is_none() && t.location.is_some() && t.history_entry.is_none()
            }),
            has_openapi: current_collection(ws).is_some_and(|c| !ws.openapi_sources(c).is_empty()),
            viewing_send,
            read_only: active.is_some_and(|t| t.history_entry.is_some()),
            runner_tab: active.is_some_and(|t| t.runner.is_some()),
            history_row: false,
            connected: active.is_some_and(|t| t.ws.is_connected()),
            folder_gone: false,
            env_target: env_target(ws, editor),
        }
    }
}

/// Whether `id` can run in situation `s`. The palette lists the others
/// disabled.
pub fn applies(id: CommandId, s: &Situation) -> bool {
    use CommandId::*;
    match id {
        // On a runner tab Send runs its folder.
        Send => s.has_tab && !s.read_only,
        // A request tab's, saved or draft; not a runner tab's.
        Save | SaveAs | CopyAsCurl | RevealInSidebar | FocusUrl | ShowRequestHistory => {
            s.has_tab && !s.read_only && !s.runner_tab
        }
        // On a History panel row it clears that row's request.
        ClearRequestHistory => (s.has_tab && !s.read_only && !s.runner_tab) || s.history_row,
        CloseTab | NextTab | PrevTab | FindInBody | ShowConsole => s.has_tab,
        OpenAsDraft => s.has_tab && s.read_only && !s.folder_gone,
        BackToLatest => s.has_tab && s.viewing_send,
        Cancel => s.running,
        Disconnect => s.connected,
        SwitchEnvironment
        | EditEnvironment
        | NewEnvironment
        | ClearRuntimeValues
        | ShowCookies
        | ClearCookies
        | ReloadFromDisk
        | NewRequestFromCurl
        | ImportPostmanEnvironment => s.has_collection,
        // Outside the sidebar, an unsaved draft in the current collection.
        NewRequest => s.has_collection,
        // The sidebar acts on its selection; see `routes_to_sidebar`.
        NewFolder => s.selected != Selected::Nothing,
        // The selected row's collection, else the current one.
        CloseCollection => s.selected != Selected::Nothing || s.has_collection,
        RenameItem | DeleteItem | MoveItemUp | MoveItemDown => {
            matches!(s.selected, Selected::Folder | Selected::Request)
        }
        DuplicateItem => s.selected == Selected::Request,
        RenameEnvironment | DuplicateEnvironment | DeleteEnvironment => s.env_target.is_some(),
        UpdateFromOpenApi => s.has_openapi,
        RunCollection => s.has_collection,
        // The selected folder or request's folder, else the active request
        // tab's.
        RunFolder => matches!(s.selected, Selected::Folder | Selected::Request) || s.request_tab,
        FindRequest
        | CommandPalette
        | ToggleSidebar
        | ToggleHistory
        | ToggleWordWrap
        | ClearAllHistory
        | ToggleDockSide
        | NewCollection
        | OpenCollection
        | ThemeSystem
        | ThemeLatte
        | ThemeFrappe
        | ThemeMacchiato
        | ThemeMocha
        | ImportOpenApi
        | ImportPostmanCollection
        | Quit => true,
    }
}

/// Commands the sidebar handles: the palette focuses it before dispatching.
pub fn routes_to_sidebar(id: CommandId) -> bool {
    use CommandId::*;
    matches!(
        id,
        NewFolder
            | CloseCollection
            | RenameItem
            | DuplicateItem
            | DeleteItem
            | MoveItemUp
            | MoveItemDown
            | RunCollection
            | RunFolder
    )
}

/// One listed command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteRow {
    pub id: CommandId,
    pub title: &'static str,
    /// The default key as shown on this OS, e.g. `⌘B` or `Ctrl+B`.
    pub key: Option<String>,
    pub enabled: bool,
    /// Char indices into `title` that matched the query.
    pub indices: Vec<usize>,
    /// What the command will act on, shown after the title (the target
    /// environment's name).
    pub detail: Option<SharedString>,
}

fn keystroke(info: &CommandInfo) -> Option<Keystroke> {
    default_key(info).map(|k| Keystroke::parse(k).expect("valid default key"))
}

fn info(id: CommandId) -> &'static CommandInfo {
    COMMANDS
        .iter()
        .find(|c| c.id == id)
        .expect("every command is in COMMANDS")
}

/// The views whose state decides which commands apply.
pub struct PaletteSources {
    pub model: Entity<WorkspaceModel>,
    pub sidebar: Entity<Sidebar>,
    pub dock: Entity<ResponseDock>,
    /// Holds whether a history tab's collection folder exists.
    pub entry: Entity<HistoryEntryView>,
    /// The open Environments dialog, if any.
    pub env_editor: Option<Entity<EnvEditor>>,
}

pub struct Palette {
    model: Entity<WorkspaceModel>,
    sidebar: Entity<Sidebar>,
    dock: Entity<ResponseDock>,
    entry: Entity<HistoryEntryView>,
    env_editor: Option<WeakEntity<EnvEditor>>,
    state: Entity<CommandState>,
    matches: Vec<(CommandId, Vec<usize>)>,
    /// Highlight the top row on the next render (the query changed).
    select_top: bool,
    restore: FocusHandle,
    /// The History panel's list had focus when the palette opened.
    history_row: bool,
    _observe: Vec<Subscription>,
}

impl Palette {
    /// Opens the palette as a modal dialog. A command runs where focus was
    /// before, or on `restore` when nothing was focused.
    pub fn open(
        sources: PaletteSources,
        restore: FocusHandle,
        history_row: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let PaletteSources {
            model,
            sidebar,
            dock,
            entry,
            env_editor,
        } = sources;
        let state = cx.new(|cx| {
            let mut state = CommandState::new(window, cx);
            // Start with no highlight, so gpui-kit doesn't scroll to its own
            // pick before `select_top` runs.
            state.set_selected_index(None, window, cx);
            state
        });
        let palette = cx.new(|cx| Palette {
            // A run ending while the palette is open changes what applies.
            _observe: vec![
                cx.observe(&model, |_, _, cx| cx.notify()),
                cx.observe(&sidebar, |_, _, cx| cx.notify()),
                cx.observe(&dock, |_, _, cx| cx.notify()),
                cx.observe(&entry, |_, _, cx| cx.notify()),
            ],
            model,
            sidebar,
            dock,
            entry,
            env_editor: env_editor.map(|e| e.downgrade()),
            state: state.clone(),
            matches: Vec::new(),
            select_top: true,
            restore: restore.clone(),
            history_row,
        });
        palette.update(cx, |p, cx| p.set_query("", cx));
        open_command_dialog("palette", palette.clone(), state, restore, window, cx);
        palette
    }

    /// The listed commands, best match first.
    pub fn rows(&self, cx: &App) -> Vec<PaletteRow> {
        let ws = &self.model.read(cx).ws;
        let entry = ws
            .active_tab()
            .and_then(|t| ws.tab(t))
            .and_then(|t| t.history_entry.as_ref())
            .map(|(id, _)| *id);
        let folder_gone =
            entry.is_some_and(|id| self.entry.read(cx).root_exists(id) == Some(false));
        let editor = self.env_editor.as_ref().and_then(|e| e.upgrade());
        let situation = Situation {
            history_row: self.history_row,
            folder_gone,
            ..Situation::of(
                ws,
                self.sidebar.read(cx),
                editor.as_ref().map(|e| e.read(cx)),
                self.dock.read(cx).viewing().is_some(),
            )
        };
        self.matches
            .iter()
            .map(|(id, indices)| {
                let info = info(*id);
                let detail = matches!(
                    id,
                    CommandId::RenameEnvironment
                        | CommandId::DuplicateEnvironment
                        | CommandId::DeleteEnvironment
                )
                .then(|| situation.env_target.clone().map(SharedString::from))
                .flatten();
                PaletteRow {
                    id: *id,
                    title: info.title,
                    key: keystroke(info).map(|k| Kbd::format(&k)),
                    enabled: applies(*id, &situation),
                    indices: indices.clone(),
                    detail,
                }
            })
            .collect()
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.matches = match_commands(query)
            .into_iter()
            .map(|(id, _, indices)| (id, indices))
            .collect();
        self.select_top = true;
        cx.notify();
    }

    /// The highlighted row, if any.
    pub fn selected(&self, cx: &App) -> Option<usize> {
        self.state.read(cx).selected_index().map(|ix| ix.row)
    }

    /// Close the palette, then dispatch the command where focus was, or in
    /// the sidebar for the commands it handles.
    fn confirm(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&(id, _)) = self.matches.get(row) else {
            return;
        };
        close_command_dialog(&self.restore, window, cx);
        // A tree that isn't drawn can't take focus; the command goes to the
        // shell.
        if routes_to_sidebar(id) && self.model.read(cx).ws.settings().tree_visible() {
            self.sidebar.focus_handle(cx).focus(window, cx);
        }
        window.dispatch_action(action_for(id), cx);
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let rows = self.rows(cx);
        if std::mem::take(&mut self.select_top) {
            let top_enabled = rows.first().is_some_and(|r| r.enabled);
            select_top(&self.state, top_enabled, window, cx);
        }
        let muted = cx.theme().muted_foreground;
        let items = rows.into_iter().enumerate().map(|(ix, row)| {
            let stroke = keystroke(info(row.id));
            CommandItem::new()
                .label(row.title)
                .disabled(!row.enabled)
                .child(move |_, _| {
                    h_flex()
                        .id(("palette-row", ix))
                        .aria_label(row.title)
                        .test_support()
                        .flex_1()
                        .gap_2()
                        .child(bold_text(row.title.to_string(), &row.indices))
                        .children(row.detail.clone().map(|detail| {
                            div()
                                .id(("palette-detail", ix))
                                .aria_label(detail.clone())
                                .test_support()
                                .ml_auto()
                                .text_sm()
                                .text_color(muted)
                                .child(detail)
                        }))
                        // Outlined: the filled badge is nearly the colour
                        // of the highlighted row.
                        .children(stroke.clone().map(|k| Kbd::new(k).outline().ml_auto()))
                })
        });
        let on_query = this.clone();
        Command::new(&self.state)
            .bordered(false)
            .filterable(false)
            .placeholder("Run a command…")
            .items(items)
            .on_query(move |query, _, cx| {
                on_query
                    .update(cx, |palette, cx| palette.set_query(query, cx))
                    .ok();
            })
            .on_confirm(move |ix, window, cx| {
                this.update(cx, |palette, cx| palette.confirm(ix.row, window, cx))
                    .ok();
            })
    }
}

/// Show `view` (which renders a `Command` over `state`) as a modal. The query
/// field takes focus; Escape closes the modal at once, even with a query.
pub(crate) fn open_command_dialog(
    id: &'static str,
    view: impl Into<AnyView>,
    state: Entity<CommandState>,
    restore: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) {
    let view: AnyView = view.into();
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            state.update(cx, |s, cx| s.focus(window, cx));
        }
        let restore = restore.clone();
        dialog
            .w(DialogSize::M.width())
            .p_0()
            .close_button(false)
            .child(
                div()
                    .id(id)
                    .test_support()
                    .capture_action(move |_: &Cancel, window, cx| {
                        close_command_dialog(&restore, window, cx);
                        cx.stop_propagation();
                    })
                    .child(view.clone()),
            )
    });
}

/// Highlight row 0 of the rows the `Command` installs this frame, or nothing
/// when that row is disabled, so Enter never falls through to another one.
/// gpui-kit picks its own highlight against the old rows when the query
/// changes, before our `on_query` swaps them, so this always follows it.
pub(crate) fn select_top(
    state: &Entity<CommandState>,
    top_enabled: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let state = state.clone();
    window.defer(cx, move |window, cx| {
        let top = top_enabled.then(|| IndexPath::new(0));
        state.update(cx, |s, cx| s.set_selected_index(top, window, cx));
    });
}

/// Close the top dialog. Focus goes back to where it was when the dialog
/// opened, or to `restore` when that was nothing.
pub(crate) fn close_command_dialog(restore: &FocusHandle, window: &mut Window, cx: &mut App) {
    window.close_dialog(cx);
    if window.focused(cx).is_none() {
        restore.focus(window, cx);
    }
}
