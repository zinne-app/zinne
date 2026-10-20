//! An editable table of name/value rows, each with an enabled checkbox and a
//! delete button. It is used for params, headers, form fields and captures.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, TestSupportExt as _,
    Window, div, px,
};
use zinne_core::model::KeyValue;

/// The table always ends with one blank row; typing into it appends another.
/// Rows keep their input entities while they exist, so typing never rebuilds
/// them. On every change it emits its entries, blank rows left out.
pub struct KvTable {
    id: &'static str,
    placeholders: (&'static str, &'static str),
    rows: Vec<KvRow>,
    /// What the rows hold: the last entries emitted or set.
    entries: Vec<KeyValue>,
}

struct KvRow {
    enabled: bool,
    name: Entity<InputState>,
    value: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Vec<KeyValue>> for KvTable {}

/// Whether every input is empty.
pub(crate) fn all_empty(inputs: &[&Entity<InputState>], cx: &App) -> bool {
    inputs.iter().all(|i| i.read(cx).value().is_empty())
}

/// A table of input rows that always ends with one blank row.
pub(crate) trait BlankRowTable: Sized + 'static {
    /// The text inputs of the last row.
    fn last_inputs(&self) -> [&Entity<InputState>; 2];
    fn push_blank_row(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Emit the table's value if it changed.
    fn changed(&mut self, cx: &mut Context<Self>);
}

/// The handler for a row input's events: typing into the blank last row
/// makes it a real one, so a new blank row is added; then the table emits.
pub(crate) fn on_row_input<T: BlankRowTable>(
    this: &mut T,
    input: &Entity<InputState>,
    event: &InputEvent,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    if let InputEvent::Change = event {
        let last = this.last_inputs();
        if last.contains(&input) && !all_empty(&last, cx) {
            this.push_blank_row(window, cx);
        }
        this.changed(cx);
    }
}

impl KvTable {
    /// `id` is the table's element id; `placeholders` label the name and
    /// value columns.
    pub fn new(
        id: &'static str,
        placeholders: (&'static str, &'static str),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut table = KvTable {
            id,
            placeholders,
            rows: Vec::new(),
            entries: Vec::new(),
        };
        table.push_row(None, window, cx);
        table
    }

    /// The entries the table holds, blank rows left out.
    pub fn entries(&self) -> &[KeyValue] {
        &self.entries
    }

    /// The number of rows, the blank one at the end included.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn focus_name(&self, row: usize, window: &mut Window, cx: &mut App) {
        self.rows[row].name.focus_handle(cx).focus(window, cx);
    }

    pub fn focus_value(&self, row: usize, window: &mut Window, cx: &mut App) {
        self.rows[row].value.focus_handle(cx).focus(window, cx);
    }

    /// Show `entries`, replacing every row. Emits nothing.
    pub fn set_entries(
        &mut self,
        entries: &[KeyValue],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rows.clear();
        for kv in entries {
            self.push_row(Some(kv), window, cx);
        }
        self.push_row(None, window, cx);
        self.entries = entries.to_vec();
        cx.notify();
    }

    fn push_row(&mut self, kv: Option<&KeyValue>, window: &mut Window, cx: &mut Context<Self>) {
        let (name_ph, value_ph) = self.placeholders;
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(name_ph));
        let value = cx.new(|cx| InputState::new(window, cx).placeholder(value_ph));
        if let Some(kv) = kv {
            name.update(cx, |s, cx| s.set_value(kv.name.clone(), window, cx));
            value.update(cx, |s, cx| s.set_value(kv.value.clone(), window, cx));
        }
        let subscriptions = [
            cx.subscribe_in(&name, window, on_row_input::<Self>),
            cx.subscribe_in(&value, window, on_row_input::<Self>),
        ];
        self.rows.push(KvRow {
            enabled: kv.is_none_or(|kv| kv.enabled),
            name,
            value,
            _subscriptions: subscriptions,
        });
    }

    fn set_enabled(&mut self, row: usize, enabled: bool, cx: &mut Context<Self>) {
        if let Some(r) = self.rows.get_mut(row) {
            r.enabled = enabled;
            self.changed(cx);
        }
    }

    fn remove(&mut self, row: usize, cx: &mut Context<Self>) {
        // The blank last row has no delete button.
        if row + 1 < self.rows.len() {
            self.rows.remove(row);
            self.changed(cx);
        }
    }
}

impl BlankRowTable for KvTable {
    fn last_inputs(&self) -> [&Entity<InputState>; 2] {
        let last = self.rows.last().expect("there is always a blank row");
        [&last.name, &last.value]
    }

    fn push_blank_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.push_row(None, window, cx);
    }

    /// Emit the entries if they changed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        let entries: Vec<KeyValue> = self
            .rows
            .iter()
            .filter(|r| !all_empty(&[&r.name, &r.value], cx))
            .map(|r| KeyValue {
                name: r.name.read(cx).value().to_string(),
                value: r.value.read(cx).value().to_string(),
                enabled: r.enabled,
            })
            .collect();
        if entries != self.entries {
            self.entries = entries.clone();
            cx.emit(entries);
        }
        cx.notify();
    }
}

/// The delete button of row `ix`, or a spacer of its width on the blank row.
pub(crate) fn delete_button(
    id: &'static str,
    ix: usize,
    blank: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui_kit::AnyElement {
    if blank {
        return div().w(px(24.)).flex_none().into_any_element();
    }
    div()
        .id((id, ix))
        .test_support()
        .flex_none()
        .child(
            Button::new("button")
                .icon(IconName::Close)
                .ghost()
                .xsmall()
                .on_click(on_click),
        )
        .into_any_element()
}

/// The enabled checkbox of row `ix`.
pub(crate) fn enabled_box(
    id: &'static str,
    ix: usize,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id((id, ix))
        .test_support()
        .flex_none()
        .child(Checkbox::new("box").checked(checked).on_change(on_change))
}

impl Render for KvTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let last = self.rows.len() - 1;
        let rows: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .map(|(ix, row)| {
                h_flex()
                    .gap_2()
                    .child(enabled_box(
                        "kv-enabled",
                        ix,
                        row.enabled,
                        cx.listener(move |this, checked: &bool, _, cx| {
                            this.set_enabled(ix, *checked, cx)
                        }),
                    ))
                    .child(div().flex_1().child(Input::new(&row.name).small()))
                    .child(div().flex_1().child(Input::new(&row.value).small()))
                    .child(delete_button(
                        "kv-delete",
                        ix,
                        ix == last,
                        cx.listener(move |this, _, _, cx| this.remove(ix, cx)),
                    ))
            })
            .collect();
        v_flex().id(self.id).test_support().gap_1().children(rows)
    }
}
