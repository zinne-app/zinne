//! The row above the URL bar: where the open request lives, whether it has
//! unsaved edits, and its file actions.

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use zinne_core::collection::RelPath;
use zinne_workspace::workspace::{CollectionId, TabId, Workspace};

use crate::actions::{
    CopyAsCurl, DeleteItem, DuplicateItem, RenameItem, RevealInSidebar, Save, SaveAs, ToggleSidebar,
};
use crate::model::parent_of;
use crate::sidebar::{RowKey, Sidebar};
use crate::ui::buttons::icon_button;

/// The row's height.
const HEADER_HEIGHT: f32 = 28.;

/// What the header row shows for one request tab.
#[derive(Clone, Debug, PartialEq)]
pub struct Crumbs {
    pub collection: String,
    /// Each folder's last path component and its path, outermost first.
    pub folders: Vec<(String, RelPath)>,
    pub name: String,
    pub edited: bool,
    /// No file yet: Save reads "Save As…".
    pub draft: bool,
    /// The request's file, if it has one.
    pub location: Option<RelPath>,
}

/// What the Save button says and whether it does anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveButton {
    pub label: &'static str,
    pub enabled: bool,
}

/// A draft saves as a new file; a saved request saves only when edited.
pub fn save_button(crumbs: &Crumbs) -> SaveButton {
    if crumbs.draft {
        SaveButton {
            label: "Save As…",
            enabled: true,
        }
    } else {
        SaveButton {
            label: "Save",
            enabled: crumbs.edited,
        }
    }
}

/// The header of tab `tab`; `None` for a runner or history tab, or an
/// unknown one.
pub fn crumbs(ws: &Workspace, tab: TabId) -> Option<Crumbs> {
    let t = ws.tab(tab)?;
    if t.runner.is_some() || t.history_entry.is_some() {
        return None;
    }
    let collection = ws.collection(t.collection)?.collection.meta.name.clone();
    let folder = match &t.location {
        Some(location) => parent_of(location),
        None => t.folder.clone().unwrap_or_else(RelPath::root),
    };
    let mut folders = Vec::new();
    let mut path = RelPath::root();
    for name in folder.components() {
        path = path.join(name);
        folders.push((name.to_string(), path.clone()));
    }
    Some(Crumbs {
        collection,
        folders,
        name: t.title(),
        edited: t.is_dirty(),
        draft: t.location.is_none(),
        location: t.location.clone(),
    })
}

/// Select the request's row in the sidebar, focus the sidebar, then run
/// `act` on it: Rename, Duplicate and Delete act on the sidebar's row. A
/// hidden sidebar is shown first.
fn on_row(
    sidebar: Entity<Sidebar>,
    key: Option<RowKey>,
    sidebar_visible: bool,
    act: fn(&mut Sidebar, &mut Window, &mut Context<Sidebar>),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| {
        let Some(key) = key.clone() else {
            return;
        };
        if !sidebar_visible {
            window.dispatch_action(Box::new(ToggleSidebar), cx);
        }
        sidebar.focus_handle(cx).focus(window, cx);
        sidebar.update(cx, |sb, cx| {
            sb.select(key, cx);
            act(sb, window, cx);
        });
    }
}

/// The header row of a request tab in collection `c`.
pub fn request_header(
    crumbs: Crumbs,
    c: CollectionId,
    sidebar: Entity<Sidebar>,
    sidebar_visible: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (muted, fg, accent) = (theme.muted_foreground, theme.foreground, theme.primary);
    let mut text = crumbs.collection.clone();
    for (name, _) in &crumbs.folders {
        text.push_str(" / ");
        text.push_str(name);
    }
    text.push_str(" / ");
    text.push_str(&crumbs.name);
    if crumbs.edited {
        text.push_str(" · edited");
    }
    let separator = || div().flex_none().child("/");
    let folders = crumbs.folders.iter().enumerate().map(|(ix, (name, path))| {
        let sidebar = sidebar.clone();
        let key = RowKey::Node {
            collection: c,
            path: path.clone(),
        };
        h_flex().gap_1().flex_none().child(separator()).child(
            div()
                .id(("crumb-folder", ix))
                .test_support()
                .cursor_pointer()
                .hover(|s| s.text_color(fg))
                .child(name.clone())
                .on_click(move |_, window, cx| {
                    if !sidebar_visible {
                        window.dispatch_action(Box::new(ToggleSidebar), cx);
                    }
                    sidebar.update(cx, |sb, cx| sb.select(key.clone(), cx));
                    sidebar.focus_handle(cx).focus(window, cx);
                }),
        )
    });
    let crumb_row = h_flex()
        .id("request-crumbs")
        .aria_label(SharedString::from(text))
        .test_support()
        .flex_1()
        .min_w_0()
        .gap_1()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_sm()
        .text_color(muted)
        .child(div().flex_none().child(crumbs.collection.clone()))
        .children(folders)
        .child(separator())
        .child(
            div()
                .min_w_0()
                .text_ellipsis()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(crumbs.name.clone()),
        )
        .when(crumbs.edited, |el| {
            el.child(div().flex_none().text_color(accent).child("· edited"))
        });
    let draft = crumbs.draft;
    let state = save_button(&crumbs);
    let row = crumbs.location.clone().map(|path| RowKey::Node {
        collection: c,
        path,
    });
    let save = Button::new("request-save")
        .small()
        .label(state.label)
        .disabled(!state.enabled)
        .on_click(|_, window, cx| window.dispatch_action(Box::new(Save), cx));
    let more = icon_button("request-more", IconName::Ellipsis, "More Actions").dropdown_menu(
        move |menu, _, _| {
            let on = |act| on_row(sidebar.clone(), row.clone(), sidebar_visible, act);
            menu.menu("Copy as cURL", Box::new(CopyAsCurl))
                .menu("Save As…", Box::new(SaveAs))
                .separator()
                .item(
                    PopupMenuItem::new("Rename…")
                        .disabled(draft)
                        .on_click(on(|sb, window, cx| sb.rename(&RenameItem, window, cx))),
                )
                .item(PopupMenuItem::new("Duplicate").disabled(draft).on_click(on(
                    |sb, window, cx| sb.duplicate(&DuplicateItem, window, cx),
                )))
                .menu_with_disabled("Reveal in Sidebar", Box::new(RevealInSidebar), draft)
                .separator()
                .item(
                    PopupMenuItem::new("Delete…")
                        .disabled(draft)
                        .on_click(on(|sb, window, cx| sb.delete(&DeleteItem, window, cx))),
                )
        },
    );
    h_flex()
        .id("request-header")
        .test_support()
        .flex_none()
        .h(px(HEADER_HEIGHT))
        .px_2()
        .gap_2()
        .child(crumb_row)
        .child(save)
        .child(more)
        .into_any_element()
}
