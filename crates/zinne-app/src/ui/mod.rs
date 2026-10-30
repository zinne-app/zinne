//! The building blocks every panel shares, so the same thing looks the same
//! everywhere: badges, headings, list rows, dialog pieces, empty states and
//! buttons.

pub mod badge;
pub mod buttons;
pub mod dialog;
pub mod empty;
pub mod header;
pub mod list_row;
pub mod segmented;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Div, ParentElement as _, SharedString, Styled as _, div, px};

/// A count next to a tab's name, e.g. `2` or `2/2`. On the active tab it
/// takes a tint of the accent.
pub fn count_pill(n: impl Into<SharedString>, active: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let (bg, fg) = if active {
        (theme.primary.opacity(0.25), theme.foreground)
    } else {
        (theme.secondary, theme.muted_foreground)
    };
    div()
        .ml_1()
        .px(px(6.))
        .rounded_full()
        .text_xs()
        .bg(bg)
        .text_color(fg)
        .child(n.into())
}

/// A content tab's name and its count. The count shows as a pill and is read
/// as `{name}, {count}` (e.g. `Headers, 2`); a tab without one reads as its
/// name. `failing` turns the pill red.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabTitle {
    pub name: &'static str,
    pub count: Option<String>,
    pub failing: bool,
}

impl TabTitle {
    /// A tab counting `n` things, with no pill at zero.
    pub fn counted(name: &'static str, n: usize) -> Self {
        TabTitle {
            name,
            count: (n > 0).then(|| n.to_string()),
            failing: false,
        }
    }

    /// What it reads as.
    pub fn aria(&self) -> String {
        match &self.count {
            Some(n) => format!("{}, {n}", self.name),
            None => self.name.to_string(),
        }
    }

    /// The pill, if it has a count.
    pub fn pill(&self, active: bool, cx: &App) -> Option<Div> {
        let danger = cx.theme().danger;
        self.count.clone().map(|n| {
            let pill = count_pill(n, active, cx);
            if self.failing {
                pill.bg(danger.opacity(0.2)).text_color(danger)
            } else {
                pill
            }
        })
    }
}
