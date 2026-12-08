//! The collection sidebar: one tree per open collection with its load
//! problems, and file operations from the context menu, the keyboard and
//! drag and drop. File operations go through [`WorkspaceModel::queue_file_op`],
//! which does the disk work off the UI thread.

use crate::ui::badge::method_badge;
use crate::ui::buttons::icon_button;
use crate::ui::dialog::{DialogSize, confirm_footer, message_element};
use crate::ui::header::panel_header;
use crate::ui::list_row::list_row;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::ui::dialog::error_note;
use gpui_kit::base::actions::{Confirm, SelectDown, SelectLeft, SelectRight, SelectUp};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DragMoveEvent, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px,
    uniform_list,
};
use zinne_core::collection::{Folder, LoadProblem, Node, RelPath};
use zinne_workspace::commands::CommandId;
use zinne_workspace::workspace::{CloseOutcome, CollectionId, FileOp, Workspace};

use crate::actions::{
    CloseCollection, DeleteItem, DuplicateItem, ImportOpenApi, ImportPostmanCollection,
    ImportPostmanEnvironment, MoveItemDown, MoveItemUp, NewCollection, NewFolder, NewRequest,
    NewRequestFromCurl, OpenCollection, ReloadFromDisk, RenameItem, RunCollection, RunFolder,
};
use crate::env::current_collection;
use crate::model::{ModelEvent, WorkspaceModel, order_key, parent_of, sibling_keys};
use crate::ui::empty::{EmptyHint, empty_state};

const CONTEXT: &str = "Sidebar";
const INDENT: f32 = 12.;

/// Tree navigation keys, active while the sidebar has focus.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("left", SelectLeft, Some(CONTEXT)),
        KeyBinding::new("right", SelectRight, Some(CONTEXT)),
        KeyBinding::new("enter", Confirm { secondary: false }, Some(CONTEXT)),
    ]
}

/// Identifies a sidebar row across rebuilds.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RowKey {
    /// A collection root (the empty path), folder or request.
    Node {
        collection: CollectionId,
        path: RelPath,
    },
    /// The inline input for a new request or folder.
    Draft,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowKind {
    Collection { expanded: bool },
    Folder { expanded: bool },
    Request { method: SharedString },
    Draft,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub key: RowKey,
    pub depth: usize,
    pub label: SharedString,
    pub kind: RowKind,
    /// A collection root or folder that holds a file that failed to load.
    pub has_problem: bool,
}

impl RowKey {
    fn collection(&self) -> Option<CollectionId> {
        match self {
            RowKey::Node { collection, .. } => Some(*collection),
            RowKey::Draft => None,
        }
    }

    fn node(c: CollectionId, path: RelPath) -> RowKey {
        RowKey::Node {
            collection: c,
            path,
        }
    }
}

impl RowKind {
    fn expanded(&self) -> Option<bool> {
        match self {
            RowKind::Collection { expanded } | RowKind::Folder { expanded } => Some(*expanded),
            _ => None,
        }
    }
}

enum EditKind {
    Rename { c: CollectionId, path: RelPath },
    NewRequest { c: CollectionId, folder: RelPath },
    NewFolder { c: CollectionId, parent: RelPath },
}

struct Editing {
    kind: EditKind,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// What is being dragged: a folder or request.
#[derive(Clone)]
struct DraggedNode {
    c: CollectionId,
    path: RelPath,
    label: SharedString,
}

/// What follows the pointer while a row is dragged: its label.
pub(crate) struct DragPreview(pub(crate) SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .child(self.0.clone())
    }
}

/// Where a drop lands relative to the row under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropPlace {
    Before,
    Into,
    After,
}

pub struct Sidebar {
    model: Entity<WorkspaceModel>,
    focus: FocusHandle,
    rows: Vec<Row>,
    /// The [`Workspace::collections_revision`] the rows were built from.
    built_revision: u64,
    /// Expansion the user chose; unlisted rows use their kind's default.
    expanded: HashMap<RowKey, bool>,
    selected: Option<RowKey>,
    editing: Option<Editing>,
    drop_hint: Option<(RowKey, DropPlace)>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl Sidebar {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            // Typing in a request notifies the model on every keystroke; only
            // a change to the collections needs the rows rebuilt.
            cx.observe(&model, |this, model, cx| {
                if model.read(cx).ws.collections_revision() != this.built_revision {
                    this.rebuild(cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&model, window, |this, _, event, window, cx| match event {
                ModelEvent::FileOpFinished { collection, result } => match result {
                    Ok(Some(path)) => this.select(RowKey::node(*collection, path.clone()), cx),
                    Ok(None) => {}
                    Err(e) => window.push_notification(error_note(e.to_string()), cx),
                },
                ModelEvent::ReloadFailed { error, .. } => {
                    let note = error_note(format!("Couldn't reload the collection: {error}"));
                    window.push_notification(note, cx);
                }
                _ => {}
            }),
        ];
        let mut sidebar = Sidebar {
            model,
            focus: cx.focus_handle(),
            rows: Vec::new(),
            built_revision: 0,
            expanded: HashMap::new(),
            selected: None,
            editing: None,
            drop_hint: None,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        sidebar.rebuild(cx);
        sidebar
    }

    /// The visible rows, top to bottom.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn selected(&self) -> Option<&RowKey> {
        self.selected.as_ref()
    }

    /// Select the row, expanding its ancestors so it is visible.
    pub fn select(&mut self, key: RowKey, cx: &mut Context<Self>) {
        match &key {
            RowKey::Node { collection, path } => {
                let mut ancestor = RelPath::root();
                self.expanded
                    .insert(RowKey::node(*collection, ancestor.clone()), true);
                let components: Vec<&str> = path.components().collect();
                for name in components.iter().take(components.len().saturating_sub(1)) {
                    ancestor = ancestor.join(name);
                    self.expanded
                        .insert(RowKey::node(*collection, ancestor.clone()), true);
                }
            }
            RowKey::Draft => {}
        }
        self.selected = Some(key);
        self.rebuild(cx);
        if let Some(ix) = self.selected_index() {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn selected_index(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        self.rows.iter().position(|r| &r.key == key)
    }

    fn selected_row(&self) -> Option<&Row> {
        self.selected_index().map(|ix| &self.rows[ix])
    }

    fn is_expanded(&self, key: &RowKey, default: bool) -> bool {
        self.expanded.get(key).copied().unwrap_or(default)
    }

    fn set_expanded(&mut self, key: RowKey, expanded: bool, cx: &mut Context<Self>) {
        self.expanded.insert(key, expanded);
        self.rebuild(cx);
        cx.notify();
    }

    /// Flatten the open collections into rows. Collections start expanded,
    /// folders collapsed, problem lists expanded.
    fn rebuild(&mut self, cx: &App) {
        let ws = &self.model.read(cx).ws;
        self.built_revision = ws.collections_revision();
        let mut rows = Vec::new();
        for open in ws.collections() {
            let c = open.id;
            let col = &open.collection;
            let root = RowKey::node(c, RelPath::root());
            let expanded = self.is_expanded(&root, true);
            rows.push(Row {
                key: root,
                depth: 0,
                label: col.meta.name.clone().into(),
                kind: RowKind::Collection { expanded },
                has_problem: false,
            });
            if !expanded {
                continue;
            }
            self.push_children(c, &col.tree, 1, &mut rows);
        }
        // Mark the root and every folder that holds a file that failed to load.
        for open in ws.collections() {
            let flagged = problem_folders(&open.collection.problems);
            for row in rows.iter_mut() {
                if let RowKey::Node { collection, path } = &row.key
                    && *collection == open.id
                    && !matches!(row.kind, RowKind::Request { .. })
                    && flagged.contains(path)
                {
                    row.has_problem = true;
                }
            }
        }
        self.rows = rows;
    }

    fn push_children(&self, c: CollectionId, folder: &Folder, depth: usize, rows: &mut Vec<Row>) {
        let new_here = match self.editing.as_ref().map(|e| &e.kind) {
            Some(EditKind::NewRequest { c: ec, folder: f })
            | Some(EditKind::NewFolder { c: ec, parent: f }) => *ec == c && *f == folder.path,
            _ => false,
        };
        if new_here {
            rows.push(Row {
                key: RowKey::Draft,
                depth,
                label: SharedString::default(),
                kind: RowKind::Draft,
                has_problem: false,
            });
        }
        for child in &folder.children {
            match child {
                Node::Folder(f) => {
                    let key = RowKey::node(c, f.path.clone());
                    let expanded = self.is_expanded(&key, false);
                    rows.push(Row {
                        key,
                        depth,
                        label: f.name.clone().into(),
                        kind: RowKind::Folder { expanded },
                        has_problem: false,
                    });
                    if expanded {
                        self.push_children(c, f, depth + 1, rows);
                    }
                }
                Node::Request(r) => rows.push(Row {
                    key: RowKey::node(c, r.path.clone()),
                    depth,
                    label: r.request.name.clone().into(),
                    kind: RowKind::Request {
                        method: r.request.method.as_str().to_string().into(),
                    },
                    has_problem: false,
                }),
            }
        }
    }

    // Keyboard navigation.

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let selectable: Vec<usize> = (0..self.rows.len())
            .filter(|&ix| self.rows[ix].key != RowKey::Draft)
            .collect();
        if selectable.is_empty() {
            return;
        }
        let next = match self
            .selected_index()
            .and_then(|ix| selectable.iter().position(|&s| s == ix))
        {
            Some(pos) => pos.saturating_add_signed(delta).min(selectable.len() - 1),
            None => 0,
        };
        let key = self.rows[selectable[next]].key.clone();
        self.select(key, cx);
    }

    fn collapse(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row().cloned() else {
            return;
        };
        if row.kind.expanded() == Some(true) {
            return self.set_expanded(row.key, false, cx);
        }
        let parent = match &row.key {
            RowKey::Node { collection, path } if !path.is_root() => {
                Some(RowKey::node(*collection, parent_of(path)))
            }
            _ => None,
        };
        if let Some(parent) = parent {
            self.select(parent, cx);
        }
    }

    fn expand(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.selected_row().cloned()
            && row.kind.expanded() == Some(false)
        {
            self.set_expanded(row.key, true, cx);
        }
    }

    fn confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.selected_row().cloned() {
            self.activate(&row, cx);
        }
    }

    /// Open a request, or toggle a folder.
    fn activate(&mut self, row: &Row, cx: &mut Context<Self>) {
        match (&row.kind, &row.key) {
            (RowKind::Request { .. }, RowKey::Node { collection, path }) => {
                let (c, path) = (*collection, path.clone());
                self.model.update(cx, |m, cx| {
                    m.ws.open_request(c, &path);
                    cx.notify();
                });
            }
            (kind, key) => {
                if let Some(expanded) = kind.expanded() {
                    self.set_expanded(key.clone(), !expanded, cx);
                }
            }
        }
    }

    fn click_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        if row.key == RowKey::Draft {
            return;
        }
        self.focus.focus(window, cx);
        self.select(row.key.clone(), cx);
        self.activate(&row, cx);
    }

    // File operations.

    /// The selected node: its collection, path and whether it is a request.
    fn selected_node(&self) -> Option<(CollectionId, RelPath, bool)> {
        let row = self.selected_row()?;
        match &row.key {
            RowKey::Node { collection, path } => Some((
                *collection,
                path.clone(),
                matches!(row.kind, RowKind::Request { .. }),
            )),
            _ => None,
        }
    }

    /// The folder new items go in: the selected folder, or the selected
    /// request's folder, or the collection root.
    fn target_folder(&self) -> Option<(CollectionId, RelPath)> {
        let row = self.selected_row()?;
        match (&row.key, &row.kind) {
            (RowKey::Node { collection, path }, RowKind::Request { .. }) => {
                Some((*collection, parent_of(path)))
            }
            (RowKey::Node { collection, path }, _) => Some((*collection, path.clone())),
            (key, _) => Some((key.collection()?, RelPath::root())),
        }
    }

    fn new_request(&mut self, _: &NewRequest, window: &mut Window, cx: &mut Context<Self>) {
        match self.target_folder() {
            Some((c, folder)) => {
                self.start_edit(EditKind::NewRequest { c, folder }, "", window, cx)
            }
            None => cx.propagate(),
        }
    }

    fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        match self.target_folder() {
            Some((c, parent)) => self.start_edit(EditKind::NewFolder { c, parent }, "", window, cx),
            None => cx.propagate(),
        }
    }

    /// Opens the runner for the selected collection's root.
    fn run_collection(&mut self, _: &RunCollection, _: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.selected.as_ref().and_then(RowKey::collection) else {
            return cx.propagate();
        };
        self.model
            .update(cx, |m, cx| m.open_runner(c, RelPath::root(), cx));
    }

    /// Opens the runner for the selected folder, or the selected request's
    /// folder. With the sidebar hidden, or nothing but the collection root,
    /// a problem row or a draft selected, the action goes on to the shell,
    /// which uses the active request tab.
    fn run_folder(&mut self, _: &RunFolder, _: &mut Window, cx: &mut Context<Self>) {
        let visible = self.model.read(cx).ws.settings().tree_visible();
        let target = self
            .selected_node()
            .filter(|(_, path, _)| visible && !path.is_root())
            .map(|(c, path, is_request)| (c, if is_request { parent_of(&path) } else { path }));
        let Some((c, folder)) = target else {
            return cx.propagate();
        };
        self.model.update(cx, |m, cx| m.open_runner(c, folder, cx));
    }

    pub fn rename(&mut self, _: &RenameItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some((c, path, _)) = self.selected_node().filter(|(_, p, _)| !p.is_root()) else {
            return;
        };
        let name = self
            .selected_row()
            .map(|r| r.label.clone())
            .unwrap_or_default();
        self.start_edit(EditKind::Rename { c, path }, &name, window, cx);
    }

    pub fn duplicate(&mut self, _: &DuplicateItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((c, path, true)) = self.selected_node() {
            self.model.update(cx, |m, cx| {
                m.queue_file_op(c, FileOp::Duplicate { path }, cx)
            });
        }
    }

    pub fn delete(&mut self, _: &DeleteItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some((c, path, _)) = self.selected_node().filter(|(_, p, _)| !p.is_root()) else {
            return;
        };
        let message: SharedString = delete_prompt(&self.model.read(cx).ws, c, &path).into();
        let model = self.model.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (model, path) = (model.clone(), path.clone());
            dialog
                .w(DialogSize::S.width())
                .title("Delete")
                .child(message_element("delete-message", message.clone()))
                .footer(confirm_footer("Delete"))
                .on_ok(move |_, _, cx| {
                    let path = path.clone();
                    model.update(cx, |m, cx| m.queue_file_op(c, FileOp::Delete { path }, cx));
                    true
                })
        });
    }

    fn close_collection(
        &mut self,
        _: &CloseCollection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The selected row's collection, else the current one: nothing is
        // selected until a row is clicked.
        let Some(c) = self
            .selected_row()
            .and_then(|row| row.key.collection())
            .or_else(|| current_collection(&self.model.read(cx).ws))
        else {
            return;
        };
        let outcome = self.model.update(cx, |m, cx| {
            let outcome = m.ws.close_collection(c);
            cx.notify();
            outcome
        });
        if outcome == CloseOutcome::Closed {
            return;
        }
        let ws = &self.model.read(cx).ws;
        let dirty = ws
            .tabs()
            .iter()
            .filter(|t| t.collection == c && t.is_dirty())
            .count();
        let name = ws
            .collection(c)
            .map(|o| o.collection.meta.name.clone())
            .unwrap_or_default();
        let message: SharedString = format!(
            "{} with unsaved changes. Close “{name}” and discard them?",
            tab_count(dirty)
        )
        .into();
        let model = self.model.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let model = model.clone();
            dialog
                .w(DialogSize::S.width())
                .title("Close Collection")
                .child(message_element("close-message", message.clone()))
                .footer(confirm_footer("Close"))
                .on_ok(move |_, _, cx| {
                    model.update(cx, |m, cx| {
                        m.ws.force_close_collection(c);
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn move_up(&mut self, _: &MoveItemUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selected(-1, cx);
    }

    fn move_down(&mut self, _: &MoveItemDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selected(1, cx);
    }

    /// Swap the selected node with its previous or next sibling and write the
    /// folder's order.
    fn move_selected(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some((c, path, _)) = self.selected_node().filter(|(_, p, _)| !p.is_root()) else {
            return;
        };
        self.model
            .update(cx, |m, cx| m.queue_move_step(c, path, delta, cx));
    }

    // Inline editing.

    fn start_edit(
        &mut self,
        kind: EditKind,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let EditKind::NewRequest { c, folder } | EditKind::NewFolder { c, parent: folder } =
            &kind
        {
            self.expanded.insert(RowKey::node(*c, folder.clone()), true);
            self.select(RowKey::node(*c, folder.clone()), cx);
        }
        let placeholder = match kind {
            EditKind::Rename { .. } => "Name",
            EditKind::NewRequest { .. } => "Request name",
            EditKind::NewFolder { .. } => "Folder name",
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(text.to_string())
        });
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
                InputEvent::Blur => this.end_edit(false, window, cx),
                _ => {}
            });
        self.editing = Some(Editing {
            kind,
            input,
            _subscription: subscription,
        });
        self.rebuild(cx);
        cx.notify();
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        let name = editing.input.read(cx).value().trim().to_string();
        self.focus.focus(window, cx);
        self.rebuild(cx);
        cx.notify();
        if name.is_empty() {
            return;
        }
        let (c, op) = match editing.kind {
            EditKind::Rename { c, path } => (
                c,
                FileOp::Rename {
                    path,
                    new_name: name,
                },
            ),
            EditKind::NewRequest { c, folder } => (c, FileOp::NewRequest { folder, name }),
            EditKind::NewFolder { c, parent } => (c, FileOp::CreateFolder { parent, name }),
        };
        self.model.update(cx, |m, cx| m.queue_file_op(c, op, cx));
    }

    /// Drop the inline input; `refocus` returns focus to the tree (on Escape,
    /// not when focus already moved elsewhere).
    fn end_edit(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_none() {
            return;
        }
        if refocus {
            self.focus.focus(window, cx);
        }
        self.rebuild(cx);
        cx.notify();
    }

    // Drag and drop.

    fn drag_move(
        &mut self,
        key: &RowKey,
        folder_like: bool,
        root: bool,
        event: &DragMoveEvent<DraggedNode>,
        cx: &mut Context<Self>,
    ) {
        if !event.bounds.contains(&event.event.position) {
            return;
        }
        let offset = (event.event.position.y - event.bounds.top()) / event.bounds.size.height;
        let place = if root || (folder_like && (0.25..0.75).contains(&offset)) {
            DropPlace::Into
        } else if offset < 0.5 {
            DropPlace::Before
        } else {
            DropPlace::After
        };
        let hint = Some((key.clone(), place));
        if self.drop_hint != hint {
            self.drop_hint = hint;
            cx.notify();
        }
    }

    /// Onto a folder: move into it. Between siblings: reorder. Between rows
    /// of another folder: move into that folder.
    fn drop_on(&mut self, dragged: &DraggedNode, key: &RowKey, cx: &mut Context<Self>) {
        let hint = self.drop_hint.take();
        cx.notify();
        let RowKey::Node {
            collection,
            path: target,
        } = key
        else {
            return;
        };
        let Some(place) = hint.filter(|(k, _)| k == key).map(|(_, p)| p) else {
            return;
        };
        let (c, path) = (dragged.c, dragged.path.clone());
        if *collection != c || *target == path {
            return;
        }
        let source = parent_of(&path);
        let op = match place {
            DropPlace::Into if source == *target => return,
            DropPlace::Into => FileOp::Move {
                path,
                dest: target.clone(),
            },
            _ if parent_of(target) != source => FileOp::Move {
                path,
                dest: parent_of(target),
            },
            _ => {
                let Some(mut order) = sibling_keys(&self.model.read(cx).ws, c, &source) else {
                    return;
                };
                let moved = order_key(&path);
                order.retain(|k| *k != moved);
                let Some(mut at) = order.iter().position(|k| *k == order_key(target)) else {
                    return;
                };
                if place == DropPlace::After {
                    at += 1;
                }
                order.insert(at, moved);
                FileOp::Reorder {
                    folder: source,
                    order,
                }
            }
        };
        self.model.update(cx, |m, cx| m.queue_file_op(c, op, cx));
    }

    // Rendering.

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[ix];
        let theme = cx.theme();
        let selected = self.selected.as_ref() == Some(&row.key);
        let indent = px(6. + INDENT * row.depth as f32);
        let base = list_row(("sidebar-row", ix), selected, cx)
            .w_full()
            .pl(indent)
            .gap_1();

        if let (RowKind::Draft, Some(editing)) = (&row.kind, &self.editing) {
            return base
                .child(div().w(px(14.)))
                .child(self.render_input(editing))
                .into_any_element();
        }
        if let (RowKey::Node { collection, path }, Some(editing)) = (&row.key, &self.editing)
            && let EditKind::Rename { c, path: p } = &editing.kind
            && c == collection
            && p == path
        {
            return base
                .child(div().w(px(14.)))
                .child(self.render_input(editing))
                .into_any_element();
        }

        let chevron = match row.kind.expanded() {
            Some(true) => Icon::new(IconName::ChevronDown)
                .size_3p5()
                .into_any_element(),
            Some(false) => Icon::new(IconName::ChevronRight)
                .size_3p5()
                .into_any_element(),
            None => div().w(px(14.)).into_any_element(),
        };
        let label_color = match row.kind {
            _ if selected => theme.sidebar_accent_foreground,
            _ => theme.sidebar_foreground,
        };
        let drop_place = self
            .drop_hint
            .as_ref()
            .filter(|(k, _)| *k == row.key)
            .map(|(_, p)| *p);
        let mut el = base
            .when(drop_place == Some(DropPlace::Into), |el| {
                el.bg(theme.drop_target)
            })
            .when(drop_place == Some(DropPlace::Before), |el| {
                el.border_t_2().border_color(theme.primary)
            })
            .when(drop_place == Some(DropPlace::After), |el| {
                el.border_b_2().border_color(theme.primary)
            })
            .child(chevron)
            .when_some(
                match &row.kind {
                    RowKind::Request { method } => Some(method.clone()),
                    _ => None,
                },
                |el, method| el.child(method_badge(method, cx)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(label_color)
                    .text_ellipsis()
                    .child(row.label.clone()),
            )
            .when(row.has_problem, |el| {
                el.child(
                    div()
                        .id(("row-problem", ix))
                        .test_support()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme.danger),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| this.click_row(ix, window, cx)),
            )
            .on_mouse_down(MouseButton::Right, {
                let key = row.key.clone();
                cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.select(key.clone(), cx);
                })
            });

        if let RowKey::Node { collection, path } = &row.key {
            let root = path.is_root();
            let folder_like = !matches!(row.kind, RowKind::Request { .. });
            if !root {
                let dragged = DraggedNode {
                    c: *collection,
                    path: path.clone(),
                    label: row.label.clone(),
                };
                el = el.on_drag(dragged, |d, _, _, cx| {
                    cx.new(|_| DragPreview(d.label.clone()))
                });
            }
            let move_key = row.key.clone();
            let drop_key = row.key.clone();
            el = el
                .on_drag_move(cx.listener(
                    move |this, event: &DragMoveEvent<DraggedNode>, _, cx| {
                        this.drag_move(&move_key, folder_like, root, event, cx)
                    },
                ))
                .on_drop(cx.listener(move |this, dragged: &DraggedNode, _, cx| {
                    this.drop_on(dragged, &drop_key, cx)
                }));
        }

        let focus = self.focus.clone();
        let (is_node, is_root, is_request) = match (&row.key, &row.kind) {
            (RowKey::Node { path, .. }, kind) => (
                true,
                path.is_root(),
                matches!(kind, RowKind::Request { .. }),
            ),
            _ => (false, false, false),
        };
        let is_folder = is_node && !is_root && !is_request;
        el.context_menu(move |menu, _, _| {
            menu.action_context(focus.clone())
                .menu("New Request", Box::new(NewRequest))
                .menu("New Folder", Box::new(NewFolder))
                .separator()
                .when(is_root, |menu| menu.menu("Run…", Box::new(RunCollection)))
                .when(is_folder, |menu| menu.menu("Run…", Box::new(RunFolder)))
                .when(is_root || is_folder, |menu| menu.separator())
                .menu_with_disabled("Rename", Box::new(RenameItem), !is_node || is_root)
                .menu_with_disabled("Duplicate", Box::new(DuplicateItem), !is_request)
                .menu_with_disabled("Delete", Box::new(DeleteItem), !is_node || is_root)
                .separator()
                .menu("Close Collection", Box::new(CloseCollection))
        })
        .into_any_element()
    }

    fn render_input(&self, editing: &Editing) -> impl IntoElement {
        div().flex_1().child(Input::new(&editing.input).small())
    }
}

impl Focusable for Sidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A drag released outside any row ends without a drop.
        if !cx.has_active_drag() {
            self.drop_hint = None;
        }
        let theme = cx.theme();
        let (bg, fg, border) = (
            theme.sidebar,
            theme.sidebar_foreground,
            theme.sidebar_border,
        );
        let body = if self.rows.is_empty() {
            empty_state(
                "empty-collection",
                IconName::BookOpen,
                "No collection open",
                Some(EmptyHint::Key {
                    before: "Press",
                    command: CommandId::OpenCollection,
                    after: " to open one",
                }),
                cx,
            )
        } else {
            uniform_list(
                "sidebar-rows",
                self.rows.len(),
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.map(|ix| this.render_row(ix, cx)).collect()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .py_1()
            .into_any_element()
        };
        let focus = self.focus.clone();
        let header = panel_header("sidebar-header", "Collections", cx)
            .child(
                // Dispatched like the command, so with no folder to put it in
                // the shell opens a draft.
                icon_button("sidebar-new", IconName::Plus, "New Request").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.focus.focus(window, cx);
                        window.dispatch_action(Box::new(NewRequest), cx);
                    },
                )),
            )
            .child({
                let focus = focus.clone();
                icon_button("sidebar-new-menu", IconName::ChevronDown, "New…").dropdown_menu(
                    move |menu, _, _| {
                        menu.action_context(focus.clone())
                            .menu("New Request", Box::new(NewRequest))
                            .menu("New Folder", Box::new(NewFolder))
                            .separator()
                            .menu("New Request From cURL…", Box::new(NewRequestFromCurl))
                            .separator()
                            .label("Import")
                            .menu("Import OpenAPI…", Box::new(ImportOpenApi))
                            .menu(
                                "Import Postman Collection…",
                                Box::new(ImportPostmanCollection),
                            )
                            .menu(
                                "Import Postman Environment…",
                                Box::new(ImportPostmanEnvironment),
                            )
                    },
                )
            })
            .child(
                icon_button("sidebar-more", IconName::Ellipsis, "More Actions").dropdown_menu(
                    move |menu, _, _| {
                        menu.action_context(focus.clone())
                            .menu("Run Collection…", Box::new(RunCollection))
                            .separator()
                            .menu("New Collection…", Box::new(NewCollection))
                            .menu("Open Collection…", Box::new(OpenCollection))
                            .menu("Reload From Disk", Box::new(ReloadFromDisk))
                            .menu("Close Collection", Box::new(CloseCollection))
                    },
                ),
            );
        v_flex()
            .id("sidebar")
            .key_context(CONTEXT)
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .bg(bg)
            .text_color(fg)
            .border_r_1()
            .border_color(border)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::collapse))
            .on_action(cx.listener(Self::expand))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::new_request))
            .on_action(cx.listener(Self::new_folder))
            .on_action(cx.listener(Self::rename))
            .on_action(cx.listener(Self::duplicate))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::run_collection))
            .on_action(cx.listener(Self::run_folder))
            .on_action(cx.listener(Self::close_collection))
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.editing.is_some() {
                    this.end_edit(true, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            // A drag that leaves the list must not leave a drop indicator.
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedNode>, _, cx| {
                    if !event.bounds.contains(&event.event.position)
                        && this.drop_hint.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
    }
}

/// The root and every folder above a file that failed to load.
fn problem_folders(problems: &[LoadProblem]) -> HashSet<RelPath> {
    let mut folders = HashSet::new();
    for problem in problems {
        let mut folder = parent_of(&problem.path);
        loop {
            let done = folder.is_root();
            folders.insert(folder.clone());
            if done {
                break;
            }
            folder = parent_of(&folder);
        }
    }
    folders
}

/// The confirmation text for deleting `path`. Deleting closes the tabs on
/// it, so unsaved changes in them are called out.
pub fn delete_prompt(ws: &Workspace, c: CollectionId, path: &RelPath) -> String {
    let what = match ws.collection(c).and_then(|o| o.collection.request(path)) {
        Some(req) => format!("the request “{}”", req.name),
        None => format!("the folder “{}” and everything in it", order_key(path)),
    };
    let mut text = format!("Delete {what}? This cannot be undone.");
    let dirty = ws.tabs_under(c, path).filter(|t| t.is_dirty()).count();
    if dirty > 0 {
        let verb = if dirty == 1 { "has" } else { "have" };
        text.push_str(&format!(
            " {} {verb} unsaved changes that will be lost.",
            tab_count(dirty)
        ));
    }
    text
}

fn tab_count(n: usize) -> String {
    if n == 1 {
        "1 open tab".to_string()
    } else {
        format!("{n} open tabs")
    }
}
