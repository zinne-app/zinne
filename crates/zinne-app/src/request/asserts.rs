//! The Asserts & Captures sub-tab: an asserts table (enabled, expression,
//! operator, value) and a captures table (enabled, variable, source).

use crate::ui::header::section_header;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{IndexPath, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use serde_json::Value;
use zinne_core::model::{Assert, AssertOp, Capture, KeyValue};

use super::choice::Choice;
use super::kv_table::{BlankRowTable, KvTable, all_empty, enabled_box, on_row_input};
use crate::ui::buttons::delete_button;

/// The operators: the id the file stores and the name the select shows.
pub const ASSERT_OPS: [(Choice, AssertOp); 8] = [
    (Choice::new("eq", "equals"), AssertOp::Eq),
    (Choice::new("neq", "not equals"), AssertOp::Neq),
    (Choice::new("gt", "greater than"), AssertOp::Gt),
    (Choice::new("lt", "less than"), AssertOp::Lt),
    (Choice::new("contains", "contains"), AssertOp::Contains),
    (Choice::new("matches", "matches"), AssertOp::Matches),
    (Choice::new("exists", "exists"), AssertOp::Exists),
    (Choice::new("isType", "is type"), AssertOp::IsType),
];

fn op_name(op: &AssertOp) -> &'static str {
    ASSERT_OPS
        .iter()
        .find(|(_, o)| o == op)
        .map(|(choice, _)| choice.id)
        .unwrap_or("eq")
}

/// An assert's expected value as typed: JSON when it parses (`200`, `true`,
/// `"200"`), the text itself otherwise. Empty means no value.
pub fn parse_assert_value(text: &str) -> Option<Value> {
    if text.is_empty() {
        return None;
    }
    Some(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string())))
}

/// The inverse of [`parse_assert_value`]: a string that would read back as
/// something else is shown quoted.
pub fn assert_value_text(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(s)) if serde_json::from_str::<Value>(s).is_err() && !s.is_empty() => {
            s.clone()
        }
        Some(v) => v.to_string(),
    }
}

/// What the tab emits: its asserts or its captures, whichever changed.
pub enum AssertsEvent {
    Asserts(Vec<Assert>),
    Captures(Vec<Capture>),
}

pub struct AssertsEditor {
    rows: Vec<AssertRow>,
    /// What the rows hold: the last asserts emitted or set.
    asserts: Vec<Assert>,
    captures: Entity<KvTable>,
    _subscriptions: Vec<Subscription>,
}

struct AssertRow {
    enabled: bool,
    op: AssertOp,
    expr: Entity<InputState>,
    value: Entity<InputState>,
    op_select: Entity<SelectState<Vec<Choice>>>,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<AssertsEvent> for AssertsEditor {}

fn to_capture(kv: &KeyValue) -> Capture {
    Capture {
        var: kv.name.clone(),
        from: kv.value.clone(),
        enabled: kv.enabled,
    }
}

impl AssertsEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let captures =
            cx.new(|cx| KvTable::new("captures-table", ("Variable", "From"), window, cx));
        let subscriptions = vec![cx.subscribe(&captures, |_, _, kvs: &Vec<KeyValue>, cx| {
            cx.emit(AssertsEvent::Captures(kvs.iter().map(to_capture).collect()))
        })];
        let mut editor = AssertsEditor {
            rows: Vec::new(),
            asserts: Vec::new(),
            captures,
            _subscriptions: subscriptions,
        };
        editor.push_row(None, window, cx);
        editor
    }

    /// The asserts the table holds, blank rows left out.
    pub fn asserts(&self) -> &[Assert] {
        &self.asserts
    }

    /// The captures the table holds.
    pub fn captures(&self, cx: &App) -> Vec<Capture> {
        self.captures
            .read(cx)
            .entries()
            .iter()
            .map(to_capture)
            .collect()
    }

    /// The number of assert rows, the blank one at the end included.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn focus_expr(&self, row: usize, window: &mut Window, cx: &mut App) {
        self.rows[row].expr.focus_handle(cx).focus(window, cx);
    }

    pub fn focus_value(&self, row: usize, window: &mut Window, cx: &mut App) {
        self.rows[row].value.focus_handle(cx).focus(window, cx);
    }

    /// Show `asserts` and `captures`, replacing every row. Emits nothing.
    pub fn set(
        &mut self,
        asserts: &[Assert],
        captures: &[Capture],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rows.clear();
        for assert in asserts {
            self.push_row(Some(assert), window, cx);
        }
        self.push_row(None, window, cx);
        self.asserts = asserts.to_vec();
        let kvs: Vec<KeyValue> = captures
            .iter()
            .map(|c| KeyValue {
                name: c.var.clone(),
                value: c.from.clone(),
                enabled: c.enabled,
            })
            .collect();
        self.captures
            .update(cx, |t, cx| t.set_entries(&kvs, window, cx));
        cx.notify();
    }

    /// Set row `row`'s operator, as picking it in the row's select does.
    pub fn choose_op(
        &mut self,
        row: usize,
        op: AssertOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(r) = self.rows.get_mut(row) else {
            return;
        };
        r.op = op;
        let name = op_name(&r.op);
        r.op_select
            .update(cx, |s, cx| s.set_selected_value(&name, window, cx));
        self.changed(cx);
    }

    fn push_row(&mut self, assert: Option<&Assert>, window: &mut Window, cx: &mut Context<Self>) {
        let expr = cx.new(|cx| InputState::new(window, cx).placeholder("res.status"));
        let value = cx.new(|cx| InputState::new(window, cx).placeholder("Value"));
        let op = assert.map_or(AssertOp::Eq, |a| a.op.clone());
        let selected = ASSERT_OPS.iter().position(|(_, o)| *o == op).unwrap_or(0);
        let names: Vec<Choice> = ASSERT_OPS.iter().map(|(choice, _)| *choice).collect();
        let op_select = cx.new(|cx| {
            SelectState::new(names, Some(IndexPath::default().row(selected)), window, cx)
        });
        if let Some(assert) = assert {
            let text = assert_value_text(assert.value.as_ref());
            expr.update(cx, |s, cx| s.set_value(assert.expr.clone(), window, cx));
            value.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        let subscriptions = [
            cx.subscribe_in(&expr, window, on_row_input::<Self>),
            cx.subscribe_in(&value, window, on_row_input::<Self>),
            cx.subscribe_in(&op_select, window, |this, select, event, window, cx| {
                let SelectEvent::Confirm(Some(name)) = event else {
                    return;
                };
                let Some(row) = this.rows.iter().position(|r| r.op_select == *select) else {
                    return;
                };
                if let Some((_, op)) = ASSERT_OPS.iter().find(|(c, _)| c.id == *name) {
                    this.choose_op(row, op.clone(), window, cx);
                }
            }),
        ];
        self.rows.push(AssertRow {
            enabled: assert.is_none_or(|a| a.enabled),
            op,
            expr,
            value,
            op_select,
            _subscriptions: subscriptions,
        });
    }
}

impl BlankRowTable for AssertsEditor {
    fn last_inputs(&self) -> [&Entity<InputState>; 2] {
        let last = self.rows.last().expect("there is always a blank row");
        [&last.expr, &last.value]
    }

    fn push_blank_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.push_row(None, window, cx);
    }

    /// Emit the asserts if they changed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        let asserts: Vec<Assert> = self
            .rows
            .iter()
            .filter(|r| !all_empty(&[&r.expr, &r.value], cx))
            .map(|r| Assert {
                expr: r.expr.read(cx).value().to_string(),
                op: r.op.clone(),
                value: match r.op {
                    AssertOp::Exists => None,
                    _ => parse_assert_value(&r.value.read(cx).value()),
                },
                enabled: r.enabled,
            })
            .collect();
        if asserts != self.asserts {
            self.asserts = asserts.clone();
            cx.emit(AssertsEvent::Asserts(asserts));
        }
        cx.notify();
    }
}

impl Render for AssertsEditor {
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
                        "assert-enabled",
                        ix,
                        row.enabled,
                        cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(row) = this.rows.get_mut(ix) {
                                row.enabled = *checked;
                                this.changed(cx);
                            }
                        }),
                    ))
                    .child(div().flex_1().child(Input::new(&row.expr).small()))
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .child(Select::new(&row.op_select).small()),
                    )
                    // `exists` takes no value.
                    .map(|el| match row.op {
                        AssertOp::Exists => el.child(div().flex_1()),
                        _ => el.child(
                            div()
                                .id(("assert-value", ix))
                                .aria_label("Value")
                                .test_support()
                                .flex_1()
                                .child(Input::new(&row.value).small()),
                        ),
                    })
                    .child(delete_button(
                        "assert-delete",
                        ix,
                        ix == last,
                        cx.listener(move |this, _, _, cx| {
                            if ix < last {
                                this.rows.remove(ix);
                                this.changed(cx);
                            }
                        }),
                    ))
            })
            .collect();
        v_flex()
            .id("asserts")
            .gap_3()
            .child(section_header("asserts-header", "Asserts", None, cx))
            .child(
                v_flex()
                    .id("asserts-table")
                    .test_support()
                    .gap_1()
                    .children(rows),
            )
            .child(section_header("captures-header", "Captures", None, cx))
            .child(self.captures.clone())
    }
}
