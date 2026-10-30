//! The one empty state: an icon, a title and an optional hint, centred in
//! whatever it fills. A key hint shows the command's keys as Kbd glyphs, as
//! the palette does.

use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, InteractiveElement as _, IntoElement, Keystroke,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, div,
};
use zinne_workspace::commands::{COMMANDS, CommandId};

use crate::actions::default_key;

/// The line under an empty state's title.
pub enum EmptyHint {
    Text(SharedString),
    /// `{before} <keys> {after}`, e.g. `Press ⌘N to create one`.
    Key {
        before: &'static str,
        command: CommandId,
        after: &'static str,
    },
}

/// `command`'s default key, if it has one.
pub fn keystroke(command: CommandId) -> Option<Keystroke> {
    let info = COMMANDS.iter().find(|c| c.id == command)?;
    default_key(info).map(|k| Keystroke::parse(k).expect("valid default key"))
}

/// An empty state with the id `id`. Its label is `{title}. {hint}`, the
/// keys spelled as their glyphs; its title has the id `empty-title`.
pub fn empty_state(
    id: &'static str,
    icon: IconName,
    title: &str,
    hint: Option<EmptyHint>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (muted, fg) = (theme.muted_foreground, theme.foreground);
    let title = SharedString::from(title.to_string());
    let (hint_text, hint_el): (Option<String>, Option<AnyElement>) = match hint {
        None => (None, None),
        Some(EmptyHint::Text(text)) => (
            Some(text.to_string()),
            Some(div().child(text).into_any_element()),
        ),
        Some(EmptyHint::Key {
            before,
            command,
            after,
        }) => match keystroke(command) {
            Some(key) => (
                Some(format!("{before} {}{after}", Kbd::format(&key))),
                Some(
                    h_flex()
                        .gap_1()
                        .child(before)
                        .child(Kbd::new(key))
                        .child(after.trim_start().to_string())
                        .into_any_element(),
                ),
            ),
            None => (None, None),
        },
    };
    let label = match &hint_text {
        Some(hint) => format!("{title}. {hint}"),
        None => title.to_string(),
    };
    v_flex()
        .id(id)
        .aria_label(SharedString::from(label))
        .test_support()
        .size_full()
        .items_center()
        .justify_center()
        .gap_1p5()
        .p_4()
        .text_sm()
        .text_center()
        .text_color(muted)
        .child(Icon::new(icon).large().text_color(muted))
        .child(
            div()
                .id("empty-title")
                .test_support()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(title),
        )
        .children(hint_el)
        .into_any_element()
}
