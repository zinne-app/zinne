//! The Path section of the Params sub-tab: one row per `:name` in the URL,
//! a read-only name and a value input. The URL decides which rows exist, so
//! there is no checkbox, no delete button and no blank row.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _,
};
use zinne_core::model::KeyValue;

/// The tooltip of an empty param's name (R3).
pub const EMPTY_TOOLTIP: &str = "empty: sent as an empty segment";

/// Rows keep their input entities while they exist, so typing never rebuilds
/// them. On every change it emits its rows.
pub struct PathParamsTable {
    /// What the rows hold: the last rows emitted or set.
    rows: Vec<KeyValue>,
    inputs: Vec<PathRow>,
}

struct PathRow {
    value: Entity<InputState>,
    _subscription: Subscription,
}

impl EventEmitter<Vec<KeyValue>> for PathParamsTable {}

impl PathParamsTable {
    pub fn new() -> Self {
        PathParamsTable {
            rows: Vec::new(),
            inputs: Vec::new(),
        }
    }

    /// The rows the table holds, one per param name of the URL.
    pub fn rows(&self) -> &[KeyValue] {
        &self.rows
    }

    pub fn focus_value(&self, row: usize, window: &mut Window, cx: &mut App) {
        if let Some(r) = self.inputs.get(row) {
            r.value.focus_handle(cx).focus(window, cx);
        }
    }

    /// Whether row `row`'s value input has the focus.
    pub fn value_focused(&self, row: usize, window: &Window, cx: &App) -> bool {
        self.inputs
            .get(row)
            .is_some_and(|r| r.value.focus_handle(cx).is_focused(window))
    }

    /// The names whose value is empty, in row order.
    pub fn empty_names(&self, cx: &App) -> Vec<String> {
        self.rows
            .iter()
            .zip(&self.inputs)
            .filter(|(_, input)| input.value.read(cx).value().is_empty())
            .map(|(kv, _)| kv.name.clone())
            .collect()
    }

    /// Show `rows`, replacing every row. Emits nothing.
    pub fn set_rows(&mut self, rows: &[KeyValue], window: &mut Window, cx: &mut Context<Self>) {
        self.inputs.clear();
        for kv in rows {
            let value = cx.new(|cx| InputState::new(window, cx).placeholder("Value"));
            value.update(cx, |s, cx| s.set_value(kv.value.clone(), window, cx));
            let subscription = cx.subscribe_in(&value, window, |this, _, event, _, cx| {
                if let InputEvent::Change = event {
                    this.changed(cx);
                }
            });
            self.inputs.push(PathRow {
                value,
                _subscription: subscription,
            });
        }
        self.rows = rows.to_vec();
        cx.notify();
    }

    /// Emit the rows if they changed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        let rows: Vec<KeyValue> = self
            .rows
            .iter()
            .zip(&self.inputs)
            .map(|(kv, input)| KeyValue {
                name: kv.name.clone(),
                value: input.value.read(cx).value().to_string(),
                enabled: true,
            })
            .collect();
        if rows != self.rows {
            self.rows = rows.clone();
            cx.emit(rows);
        }
        cx.notify();
    }
}

impl Default for PathParamsTable {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for PathParamsTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, normal) = (theme.danger, theme.foreground);
        let rows: Vec<_> = self
            .rows
            .iter()
            .zip(&self.inputs)
            .enumerate()
            .map(|(ix, (kv, input))| {
                let empty = input.value.read(cx).value().is_empty();
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id(("path-name", ix))
                            .aria_label(kv.name.clone())
                            .test_support()
                            .flex_1()
                            .text_sm()
                            .text_color(if empty { danger } else { normal })
                            .when(empty, |el| {
                                el.tooltip(|window, cx| {
                                    Tooltip::new(EMPTY_TOOLTIP).build(window, cx)
                                })
                            })
                            .child(kv.name.clone()),
                    )
                    .child(div().flex_1().child(Input::new(&input.value).small()))
            })
            .collect();
        v_flex()
            .id("path-params-table")
            .test_support()
            .gap_1()
            .children(rows)
    }
}
