//! The four built-in Catppuccin themes, kept as data in `themes/catppuccin.json`.

use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::{App, Window, WindowAppearance};
use zinne_workspace::settings::ThemeChoice;

const CATPPUCCIN: &str = include_str!("../themes/catppuccin.json");

pub const LATTE: &str = "Catppuccin Latte";
pub const FRAPPE: &str = "Catppuccin Frappé";
pub const MACCHIATO: &str = "Catppuccin Macchiato";
pub const MOCHA: &str = "Catppuccin Mocha";

/// Register the Catppuccin themes. Call after `gpui_kit::init`.
pub fn load_themes(cx: &mut App) {
    ThemeRegistry::global_mut(cx)
        .load_themes_from_str(CATPPUCCIN)
        .expect("bundled catppuccin.json is a valid theme set");
}

/// The theme a choice resolves to: `System` follows the appearance (Mocha when
/// dark, Latte when light); a picked flavour ignores it.
pub fn theme_for(choice: ThemeChoice, appearance: WindowAppearance) -> &'static str {
    match choice {
        ThemeChoice::System => match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => MOCHA,
            WindowAppearance::Light | WindowAppearance::VibrantLight => LATTE,
        },
        ThemeChoice::Latte => LATTE,
        ThemeChoice::Frappe => FRAPPE,
        ThemeChoice::Macchiato => MACCHIATO,
        ThemeChoice::Mocha => MOCHA,
    }
}

/// Apply `choice`, following `window.appearance()` for `System`.
pub fn apply_theme(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    apply_theme_for(choice, window.appearance(), cx);
}

/// Apply `choice` as if the system appearance were `appearance`.
pub fn apply_theme_for(choice: ThemeChoice, appearance: WindowAppearance, cx: &mut App) {
    let name = theme_for(choice, appearance);
    let Some(config) = ThemeRegistry::global(cx).themes().get(name).cloned() else {
        return;
    };
    Theme::update(cx, |theme| theme.apply_config(&config));
}
