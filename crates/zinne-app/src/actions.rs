//! One GPUI action per `CommandId`, and the default keymap built from `COMMANDS`.

use gpui_kit::{Action, KeyBinding, KeyBindingContextPredicate, actions};
use zinne_workspace::commands::{COMMANDS, CommandId, CommandInfo};

actions!(
    rc,
    [
        Send,
        Cancel,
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
        Disconnect,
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
    ]
);

// The Environments list's own actions, for its key context `EnvList` (bound
// by `env::list::key_bindings`). The row menu shows their keys next to its
// items.
actions!(
    rc,
    [
        EnvListUp,
        EnvListDown,
        EnvListRename,
        EnvListDelete,
        EnvListMoveUp,
        EnvListMoveDown,
        EnvListMenu,
    ]
);

pub fn action_for(id: CommandId) -> Box<dyn Action> {
    match id {
        CommandId::Send => Box::new(Send),
        CommandId::Cancel => Box::new(Cancel),
        CommandId::Save => Box::new(Save),
        CommandId::SaveAs => Box::new(SaveAs),
        CommandId::NewRequest => Box::new(NewRequest),
        CommandId::NewFolder => Box::new(NewFolder),
        CommandId::CloseTab => Box::new(CloseTab),
        CommandId::NextTab => Box::new(NextTab),
        CommandId::PrevTab => Box::new(PrevTab),
        CommandId::FindRequest => Box::new(FindRequest),
        CommandId::CommandPalette => Box::new(CommandPalette),
        CommandId::ToggleSidebar => Box::new(ToggleSidebar),
        CommandId::ToggleDockSide => Box::new(ToggleDockSide),
        CommandId::SwitchEnvironment => Box::new(SwitchEnvironment),
        CommandId::EditEnvironment => Box::new(EditEnvironment),
        CommandId::NewEnvironment => Box::new(NewEnvironment),
        CommandId::ClearRuntimeValues => Box::new(ClearRuntimeValues),
        CommandId::ShowCookies => Box::new(ShowCookies),
        CommandId::ClearCookies => Box::new(ClearCookies),
        CommandId::NewCollection => Box::new(NewCollection),
        CommandId::OpenCollection => Box::new(OpenCollection),
        CommandId::CloseCollection => Box::new(CloseCollection),
        CommandId::FocusUrl => Box::new(FocusUrl),
        CommandId::RenameItem => Box::new(RenameItem),
        CommandId::DuplicateItem => Box::new(DuplicateItem),
        CommandId::DeleteItem => Box::new(DeleteItem),
        CommandId::RenameEnvironment => Box::new(RenameEnvironment),
        CommandId::DuplicateEnvironment => Box::new(DuplicateEnvironment),
        CommandId::DeleteEnvironment => Box::new(DeleteEnvironment),
        CommandId::ReloadFromDisk => Box::new(ReloadFromDisk),
        CommandId::ThemeSystem => Box::new(ThemeSystem),
        CommandId::ThemeLatte => Box::new(ThemeLatte),
        CommandId::ThemeFrappe => Box::new(ThemeFrappe),
        CommandId::ThemeMacchiato => Box::new(ThemeMacchiato),
        CommandId::ThemeMocha => Box::new(ThemeMocha),
        CommandId::FindInBody => Box::new(FindInBody),
        CommandId::MoveItemUp => Box::new(MoveItemUp),
        CommandId::MoveItemDown => Box::new(MoveItemDown),
        CommandId::NewRequestFromCurl => Box::new(NewRequestFromCurl),
        CommandId::CopyAsCurl => Box::new(CopyAsCurl),
        CommandId::Disconnect => Box::new(Disconnect),
        CommandId::RevealInSidebar => Box::new(RevealInSidebar),
        CommandId::ImportOpenApi => Box::new(ImportOpenApi),
        CommandId::UpdateFromOpenApi => Box::new(UpdateFromOpenApi),
        CommandId::ImportPostmanCollection => Box::new(ImportPostmanCollection),
        CommandId::ImportPostmanEnvironment => Box::new(ImportPostmanEnvironment),
        CommandId::ShowConsole => Box::new(ShowConsole),
        CommandId::ShowRequestHistory => Box::new(ShowRequestHistory),
        CommandId::ClearRequestHistory => Box::new(ClearRequestHistory),
        CommandId::BackToLatest => Box::new(BackToLatest),
        CommandId::OpenAsDraft => Box::new(OpenAsDraft),
        CommandId::ToggleHistory => Box::new(ToggleHistory),
        CommandId::ClearAllHistory => Box::new(ClearAllHistory),
        CommandId::RunCollection => Box::new(RunCollection),
        CommandId::RunFolder => Box::new(RunFolder),
        CommandId::ToggleWordWrap => Box::new(ToggleWordWrap),
        CommandId::Quit => Box::new(Quit),
    }
}

/// The command's default key on this OS, e.g. `cmd-o` on macOS, `ctrl-o` on Linux.
pub fn default_key(info: &CommandInfo) -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        info.key_mac
    } else {
        info.key_linux
    }
}

/// The default bindings for the current OS, each scoped to its command's context.
pub fn keymap() -> Vec<KeyBinding> {
    COMMANDS
        .iter()
        .filter_map(|c| {
            let key = default_key(c)?;
            let context = c.context.map(|ctx| {
                KeyBindingContextPredicate::parse(ctx)
                    .expect("valid key context")
                    .into()
            });
            let binding = KeyBinding::load(
                key,
                action_for(c.id),
                context,
                false,
                None,
                &gpui_kit::DummyKeyboardMapper,
            )
            .expect("valid default key");
            Some(binding)
        })
        .collect()
}

/// A short label for the command's default key: `⌘O` on macOS, `Ctrl+O` on Linux.
pub fn key_label(id: CommandId) -> Option<String> {
    let key = default_key(COMMANDS.iter().find(|c| c.id == id)?)?;
    let parts: Vec<String> = key
        .split('-')
        .map(|part| {
            let mac = cfg!(target_os = "macos");
            match part {
                "cmd" if mac => "⌘".to_string(),
                "shift" if mac => "⇧".to_string(),
                "alt" if mac => "⌥".to_string(),
                "ctrl" if mac => "⌃".to_string(),
                "ctrl" => "Ctrl".to_string(),
                "shift" => "Shift".to_string(),
                "alt" => "Alt".to_string(),
                key => {
                    let mut chars = key.chars();
                    chars.next().map_or_else(String::new, |first| {
                        first.to_uppercase().chain(chars).collect()
                    })
                }
            }
        })
        .collect();
    Some(if cfg!(target_os = "macos") {
        parts.concat()
    } else {
        parts.join("+")
    })
}
