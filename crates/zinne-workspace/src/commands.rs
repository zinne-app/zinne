//! The command table: one source of truth for palette titles and default keys.

use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandId {
    Send,
    Cancel,
    Disconnect,
    Save,
    SaveAs,
    NewRequest,
    NewFolder,
    CloseTab,
    NextTab,
    PrevTab,
    FindRequest,
    CommandPalette,
    ToggleSidebar,
    ToggleDockSide,
    SwitchEnvironment,
    EditEnvironment,
    NewEnvironment,
    ClearRuntimeValues,
    ShowCookies,
    ClearCookies,
    NewCollection,
    OpenCollection,
    CloseCollection,
    FocusUrl,
    RenameItem,
    DuplicateItem,
    DeleteItem,
    RenameEnvironment,
    DuplicateEnvironment,
    DeleteEnvironment,
    ReloadFromDisk,
    ThemeSystem,
    ThemeLatte,
    ThemeFrappe,
    ThemeMacchiato,
    ThemeMocha,
    FindInBody,
    MoveItemUp,
    MoveItemDown,
    NewRequestFromCurl,
    CopyAsCurl,
    RevealInSidebar,
    ImportOpenApi,
    UpdateFromOpenApi,
    ImportPostmanCollection,
    ImportPostmanEnvironment,
    ShowConsole,
    ShowRequestHistory,
    ClearRequestHistory,
    BackToLatest,
    OpenAsDraft,
    ToggleHistory,
    ClearAllHistory,
    RunCollection,
    RunFolder,
    ToggleWordWrap,
    Quit,
}

impl CommandId {
    pub const ALL: [CommandId; 57] = [
        CommandId::Send,
        CommandId::Cancel,
        CommandId::Disconnect,
        CommandId::Save,
        CommandId::SaveAs,
        CommandId::NewRequest,
        CommandId::NewFolder,
        CommandId::CloseTab,
        CommandId::NextTab,
        CommandId::PrevTab,
        CommandId::FindRequest,
        CommandId::CommandPalette,
        CommandId::ToggleSidebar,
        CommandId::ToggleDockSide,
        CommandId::SwitchEnvironment,
        CommandId::EditEnvironment,
        CommandId::NewEnvironment,
        CommandId::ClearRuntimeValues,
        CommandId::ShowCookies,
        CommandId::ClearCookies,
        CommandId::NewCollection,
        CommandId::OpenCollection,
        CommandId::CloseCollection,
        CommandId::FocusUrl,
        CommandId::RenameItem,
        CommandId::DuplicateItem,
        CommandId::DeleteItem,
        CommandId::RenameEnvironment,
        CommandId::DuplicateEnvironment,
        CommandId::DeleteEnvironment,
        CommandId::ReloadFromDisk,
        CommandId::ThemeSystem,
        CommandId::ThemeLatte,
        CommandId::ThemeFrappe,
        CommandId::ThemeMacchiato,
        CommandId::ThemeMocha,
        CommandId::FindInBody,
        CommandId::MoveItemUp,
        CommandId::MoveItemDown,
        CommandId::NewRequestFromCurl,
        CommandId::CopyAsCurl,
        CommandId::RevealInSidebar,
        CommandId::ImportOpenApi,
        CommandId::UpdateFromOpenApi,
        CommandId::ImportPostmanCollection,
        CommandId::ImportPostmanEnvironment,
        CommandId::ShowConsole,
        CommandId::ShowRequestHistory,
        CommandId::ClearRequestHistory,
        CommandId::BackToLatest,
        CommandId::OpenAsDraft,
        CommandId::ToggleHistory,
        CommandId::ClearAllHistory,
        CommandId::RunCollection,
        CommandId::RunFolder,
        CommandId::ToggleWordWrap,
        CommandId::Quit,
    ];
}

#[derive(Clone, Copy, Debug)]
pub struct CommandInfo {
    pub id: CommandId,
    pub title: &'static str,
    pub key_mac: Option<&'static str>,
    pub key_linux: Option<&'static str>,
    /// GPUI key context the binding is scoped to; `None` is global.
    pub context: Option<&'static str>,
}

const fn cmd(
    id: CommandId,
    title: &'static str,
    key_mac: Option<&'static str>,
    key_linux: Option<&'static str>,
    context: Option<&'static str>,
) -> CommandInfo {
    CommandInfo {
        id,
        title,
        key_mac,
        key_linux,
        context,
    }
}

const fn plain(id: CommandId, title: &'static str) -> CommandInfo {
    cmd(id, title, None, None, None)
}

pub const COMMANDS: &[CommandInfo] = &[
    cmd(
        CommandId::Send,
        "Send Request",
        Some("cmd-enter"),
        Some("ctrl-enter"),
        None,
    ),
    cmd(
        CommandId::Cancel,
        "Cancel Request",
        Some("escape"),
        Some("escape"),
        Some("RequestTab"),
    ),
    cmd(CommandId::Save, "Save", Some("cmd-s"), Some("ctrl-s"), None),
    cmd(
        CommandId::SaveAs,
        "Save As…",
        Some("cmd-shift-s"),
        Some("ctrl-shift-s"),
        None,
    ),
    cmd(
        CommandId::NewRequest,
        "New Request",
        Some("cmd-n"),
        Some("ctrl-n"),
        None,
    ),
    plain(CommandId::NewFolder, "New Folder"),
    cmd(
        CommandId::CloseTab,
        "Close Tab",
        Some("cmd-w"),
        Some("ctrl-w"),
        None,
    ),
    cmd(
        CommandId::NextTab,
        "Next Tab",
        Some("ctrl-tab"),
        Some("ctrl-tab"),
        None,
    ),
    cmd(
        CommandId::PrevTab,
        "Previous Tab",
        Some("ctrl-shift-tab"),
        Some("ctrl-shift-tab"),
        None,
    ),
    cmd(
        CommandId::FindRequest,
        "Find Request",
        Some("cmd-p"),
        Some("ctrl-p"),
        None,
    ),
    cmd(
        CommandId::CommandPalette,
        "Command Palette",
        Some("cmd-shift-p"),
        Some("ctrl-shift-p"),
        None,
    ),
    cmd(
        CommandId::ToggleSidebar,
        "Toggle Sidebar",
        Some("cmd-b"),
        Some("ctrl-b"),
        None,
    ),
    cmd(
        CommandId::ToggleDockSide,
        "Toggle Response Dock Side",
        Some("cmd-shift-d"),
        Some("ctrl-shift-d"),
        None,
    ),
    cmd(
        CommandId::SwitchEnvironment,
        "Switch Environment",
        Some("cmd-e"),
        Some("ctrl-e"),
        None,
    ),
    cmd(
        CommandId::EditEnvironment,
        "Edit Environments…",
        Some("cmd-shift-e"),
        Some("ctrl-shift-e"),
        None,
    ),
    plain(CommandId::NewEnvironment, "New Environment"),
    plain(CommandId::ClearRuntimeValues, "Clear Runtime Values"),
    plain(CommandId::ShowCookies, "Cookies…"),
    plain(CommandId::ClearCookies, "Clear Cookies"),
    plain(CommandId::NewCollection, "New Collection…"),
    cmd(
        CommandId::OpenCollection,
        "Open Collection…",
        Some("cmd-o"),
        Some("ctrl-o"),
        None,
    ),
    plain(CommandId::CloseCollection, "Close Collection"),
    cmd(
        CommandId::FocusUrl,
        "Focus URL",
        Some("cmd-l"),
        Some("ctrl-l"),
        None,
    ),
    plain(CommandId::RenameItem, "Rename"),
    plain(CommandId::DuplicateItem, "Duplicate"),
    plain(CommandId::DeleteItem, "Delete"),
    // After the sidebar's Rename, Duplicate and Delete, so those win a tie
    // on their own titles.
    plain(CommandId::RenameEnvironment, "Rename Environment"),
    plain(CommandId::DuplicateEnvironment, "Duplicate Environment"),
    plain(CommandId::DeleteEnvironment, "Delete Environment"),
    plain(CommandId::ReloadFromDisk, "Reload From Disk"),
    plain(CommandId::ThemeSystem, "Theme: System"),
    plain(CommandId::ThemeLatte, "Theme: Catppuccin Latte"),
    plain(CommandId::ThemeFrappe, "Theme: Catppuccin Frappé"),
    plain(CommandId::ThemeMacchiato, "Theme: Catppuccin Macchiato"),
    plain(CommandId::ThemeMocha, "Theme: Catppuccin Mocha"),
    cmd(
        CommandId::FindInBody,
        "Find in Response Body",
        Some("cmd-f"),
        Some("ctrl-f"),
        Some("ResponseBody"),
    ),
    cmd(
        CommandId::ToggleWordWrap,
        "Toggle Word Wrap",
        Some("alt-z"),
        Some("alt-z"),
        Some("ResponseBody"),
    ),
    cmd(
        CommandId::MoveItemUp,
        "Move Up",
        Some("alt-up"),
        Some("alt-up"),
        Some("Sidebar"),
    ),
    cmd(
        CommandId::MoveItemDown,
        "Move Down",
        Some("alt-down"),
        Some("alt-down"),
        Some("Sidebar"),
    ),
    plain(CommandId::NewRequestFromCurl, "New Request from cURL…"),
    plain(CommandId::CopyAsCurl, "Copy as cURL"),
    plain(CommandId::Disconnect, "Disconnect WebSocket"),
    plain(CommandId::RevealInSidebar, "Reveal in Sidebar"),
    plain(CommandId::ImportOpenApi, "Import OpenAPI…"),
    plain(CommandId::UpdateFromOpenApi, "Update from OpenAPI…"),
    plain(
        CommandId::ImportPostmanCollection,
        "Import Postman Collection…",
    ),
    plain(
        CommandId::ImportPostmanEnvironment,
        "Import Postman Environment…",
    ),
    plain(CommandId::ShowConsole, "Show Console"),
    plain(CommandId::ShowRequestHistory, "Show Request History"),
    plain(CommandId::ClearRequestHistory, "Clear Request History"),
    plain(CommandId::BackToLatest, "Back to Latest"),
    plain(CommandId::OpenAsDraft, "Open as Draft"),
    cmd(
        CommandId::ToggleHistory,
        "Toggle Recent",
        Some("cmd-shift-h"),
        Some("ctrl-shift-h"),
        None,
    ),
    plain(CommandId::ClearAllHistory, "Clear All History…"),
    plain(CommandId::RunCollection, "Run Collection…"),
    plain(CommandId::RunFolder, "Run Folder…"),
    cmd(CommandId::Quit, "Quit", Some("cmd-q"), Some("ctrl-q"), None),
];

/// Commands whose title matches `query`, best first (ties in table order), with
/// the matched char indices. An empty query lists every command in table order.
pub fn match_commands(query: &str) -> Vec<(CommandId, i64, Vec<usize>)> {
    if query.is_empty() {
        return COMMANDS.iter().map(|c| (c.id, 0, Vec::new())).collect();
    }
    let matcher = SkimMatcherV2::default();
    let mut out: Vec<_> = COMMANDS
        .iter()
        .filter_map(|c| {
            let (score, indices) = matcher.fuzzy_indices(c.title, query)?;
            Some((c.id, score, indices))
        })
        .collect();
    out.sort_by_key(|(_, score, _)| std::cmp::Reverse(*score));
    out
}
