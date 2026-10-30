//! The four built-in Catppuccin themes, kept as data in `themes/catppuccin.json`.
//! Each theme also carries a `zinne` block: the method and status colours,
//! which gpui-kit's theme config ignores and this module reads.

use std::collections::HashMap;
use std::sync::OnceLock;

use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::{App, Global, Hsla, Window, WindowAppearance, rgb};
use serde_json::Value;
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
    static BUNDLED: OnceLock<HashMap<String, ZinneColors>> = OnceLock::new();
    let colors = BUNDLED
        .get_or_init(|| parse_zinne_colors(CATPPUCCIN))
        .get(name)
        .copied();
    cx.set_global(ZinneTheme(colors));
}

/// The colours a method or a status is drawn in, from a theme's `zinne` block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZinneColors {
    pub method_get: Hsla,
    pub method_post: Hsla,
    pub method_put: Hsla,
    pub method_patch: Hsla,
    pub method_delete: Hsla,
    pub method_other: Hsla,
    pub status_2xx: Hsla,
    pub status_3xx: Hsla,
    pub status_4xx: Hsla,
    pub status_5xx: Hsla,
}

/// The applied theme's Zinne colours; `None` when it has no `zinne` block.
struct ZinneTheme(Option<ZinneColors>);

impl Global for ZinneTheme {}

/// The applied theme's Zinne colours, if it has them.
pub fn zinne_colors(cx: &App) -> Option<&ZinneColors> {
    cx.try_global::<ZinneTheme>().and_then(|t| t.0.as_ref())
}

/// The `zinne` block of every theme in the theme set `json`, by theme name.
/// A theme without a complete, valid block is left out.
pub fn parse_zinne_colors(json: &str) -> HashMap<String, ZinneColors> {
    let Ok(set) = serde_json::from_str::<Value>(json) else {
        return HashMap::new();
    };
    let themes = set["themes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    themes
        .iter()
        .filter_map(|theme| {
            let name = theme["name"].as_str()?;
            let block = &theme["zinne"];
            let color = |key: &str| hex_color(block[key].as_str()?);
            let colors = ZinneColors {
                method_get: color("method.get")?,
                method_post: color("method.post")?,
                method_put: color("method.put")?,
                method_patch: color("method.patch")?,
                method_delete: color("method.delete")?,
                method_other: color("method.other")?,
                status_2xx: color("status.2xx")?,
                status_3xx: color("status.3xx")?,
                status_4xx: color("status.4xx")?,
                status_5xx: color("status.5xx")?,
            };
            Some((name.to_string(), colors))
        })
        .collect()
}

/// `#rrggbb` as a colour.
fn hex_color(text: &str) -> Option<Hsla> {
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6)?;
    u32::from_str_radix(digits, 16).ok().map(|v| rgb(v).into())
}
