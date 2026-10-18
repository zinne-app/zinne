//! ⌘⇧P: a modal listing every command with its key. Enter runs the
//! highlighted command; commands that don't apply right now are disabled.

use std::cell::Cell;

use gpui_kit::base::actions::Cancel;
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex};
use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement as _, Render, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window, div, px,
};
use rc_workspace::commands::{COMMANDS, CommandId, CommandInfo, match_commands};
use rc_workspace::workspace::{RunState, Workspace};

use crate::actions::{action_for, default_key};
use crate::finder::bold_text;
use crate::model::WorkspaceModel;

/// What a command can act on right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Situation {
    pub has_collection: bool,
    pub has_tab: bool,
    /// The active tab's request is running.
    pub running: bool,
}

impl Situation {
    pub fn of(ws: &Workspace) -> Self {
        let active = ws.active_tab().and_then(|t| ws.tab(t));
        Situation {
            has_collection: !ws.collections().is_empty(),
            has_tab: active.is_some(),
            running: active.is_some_and(|t| matches!(t.run, RunState::Running { .. })),
        }
    }
}

/// Whether `id` can run in situation `s`. The palette lists the others
/// disabled.
pub fn applies(id: CommandId, s: Situation) -> bool {
    use CommandId::*;
    match id {
        Send | Save | SaveAs | CloseTab | NextTab | PrevTab | FocusUrl | FindInBody => s.has_tab,
        Cancel => s.running,
        NewRequest | NewFolder | SwitchEnvironment | EditEnvironment | ClearRuntimeValues
        | CloseCollection | ReloadFromDisk | RenameItem | DuplicateItem | DeleteItem
        | MoveItemUp | MoveItemDown => s.has_collection,
        FindRequest | CommandPalette | ToggleSidebar | ToggleDockSide | ShowCookies
        | ClearCookies | OpenCollection | ThemeSystem | ThemeLatte | ThemeFrappe
        | ThemeMacchiato | ThemeMocha | Quit => true,
    }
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

pub struct Palette {
    model: Entity<WorkspaceModel>,
    state: Entity<CommandState>,
    matches: Vec<(CommandId, Vec<usize>)>,
    restore: FocusHandle,
    _observe: Subscription,
}

impl Palette {
    /// Opens the palette as a modal dialog. A command runs where focus was
    /// before, or on `restore` when nothing was focused.
    pub fn open(
        model: Entity<WorkspaceModel>,
        restore: FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let state = cx.new(|cx| CommandState::new(window, cx));
        let palette = cx.new(|cx| Palette {
            // A run ending while the palette is open changes what applies.
            _observe: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            state: state.clone(),
            matches: Vec::new(),
            restore: restore.clone(),
        });
        palette.update(cx, |p, cx| p.set_query("", cx));
        open_command_dialog("palette", palette.clone(), state, restore, window, cx);
        palette
    }

    /// The listed commands, best match first.
    pub fn rows(&self, cx: &App) -> Vec<PaletteRow> {
        let situation = Situation::of(&self.model.read(cx).ws);
        self.matches
            .iter()
            .map(|(id, indices)| {
                let info = info(*id);
                PaletteRow {
                    id: *id,
                    title: info.title,
                    key: keystroke(info).map(|k| Kbd::format(&k)),
                    enabled: applies(*id, situation),
                    indices: indices.clone(),
                }
            })
            .collect()
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.matches = match_commands(query)
            .into_iter()
            .map(|(id, _, indices)| (id, indices))
            .collect();
        cx.notify();
    }

    /// Close the palette, then dispatch the command where focus was.
    fn confirm(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, _)) = self.matches.get(row) else {
            return;
        };
        let action = action_for(*id);
        close_command_dialog(&self.restore, window, cx);
        window.dispatch_action(action, cx);
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let items = self.rows(cx).into_iter().enumerate().map(|(ix, row)| {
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
                        .children(stroke.clone().map(|k| Kbd::new(k).ml_auto()))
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
        dialog.w(px(560.)).p_0().close_button(false).child(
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

/// Close the top dialog. Focus goes back to where it was when the dialog
/// opened, or to `restore` when that was nothing.
pub(crate) fn close_command_dialog(restore: &FocusHandle, window: &mut Window, cx: &mut App) {
    window.close_dialog(cx);
    if window.focused(cx).is_none() {
        restore.focus(window, cx);
    }
}
