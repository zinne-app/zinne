//! The one empty state: an icon, a title and an optional hint, centred in
//! whatever it fills. A key hint shows the command's keys as Kbd glyphs, as
//! the palette does.

use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ElementId, FontWeight, InteractiveElement as _, IntoElement, Keystroke,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, div,
};
use zinne_workspace::commands::{COMMANDS, CommandId};

use crate::actions::{action_for, default_key};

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

/// A full-width row that runs `command`: `label` on the left, the command's
/// keys on the right when it has a default key. Its accessible name is
/// `{label} {keys}`, or `label` alone.
pub fn action_row(
    id: impl Into<ElementId>,
    label: &'static str,
    command: CommandId,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let key = keystroke(command);
    let name = match &key {
        Some(key) => format!("{label} {}", Kbd::format(key)),
        None => label.to_string(),
    };
    h_flex()
        .id(id)
        .aria_label(SharedString::from(name))
        .test_support()
        .w_full()
        .justify_between()
        .gap_4()
        .px_2()
        .py_1()
        .rounded(theme.radius)
        .text_sm()
        .text_color(theme.foreground)
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .child(label)
        .children(key.map(Kbd::new))
        .on_click(move |_, window, cx| window.dispatch_action(action_for(command), cx))
        .into_any_element()
}
