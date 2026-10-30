//! A select option that shows a label but keeps the id the TOML file stores.

use gpui_kit::SharedString;
use gpui_kit::component::select::SelectItem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    /// What the file stores and the select reports, e.g. `apikey`.
    pub id: &'static str,
    /// What the select shows, e.g. `API Key`.
    pub label: &'static str,
}

impl Choice {
    pub const fn new(id: &'static str, label: &'static str) -> Self {
        Choice { id, label }
    }
}

impl SelectItem for Choice {
    type Value = &'static str;

    fn title(&self) -> SharedString {
        self.label.into()
    }

    fn value(&self) -> &Self::Value {
        &self.id
    }
}

/// The label of `id` among `choices`, or the id itself when it isn't one.
pub fn label_of<'a>(choices: impl IntoIterator<Item = &'a Choice>, id: &'a str) -> &'a str {
    choices
        .into_iter()
        .find(|c| c.id == id)
        .map_or(id, |c| c.label)
}
