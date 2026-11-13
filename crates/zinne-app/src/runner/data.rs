//! The runner tab's data file (§4.1): **Select file…**, the chosen file's
//! name, format and row count, a Preview of its first rows, a clear
//! button, and the error line when it can't be used.

use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use zinne_core::data_file::{DataFile, DataFileError, DataFormat, value_text};
use zinne_core::vars::VarContext;
use zinne_workspace::runner::DataChoice;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::workspace::TabId;

use super::RunnerView;
use crate::ui::buttons::icon_button;
use crate::ui::dialog::error_note;

/// Rows the preview shows.
const PREVIEW_ROWS: usize = 10;
/// The width of one preview cell; longer text is truncated.
const CELL_WIDTH: f32 = 120.;

/// What the options area shows of the chosen data file.
pub(super) struct DataShown {
    /// The file's name.
    name: String,
    /// The parsed file, when it can be used.
    file: Option<Arc<DataFile>>,
    /// The error line, when it can't.
    pub(super) error: Option<String>,
    /// Columns the active environment declares secret: the preview masks
    /// their values.
    secret_columns: Vec<String>,
}

/// The data row iteration `iteration` uses (the last row once the file runs
/// out), as its first two columns: `id = 2, name = Bob`. Secret columns show
/// as the mask; each value is cut to [`HINT_VALUE`] characters.
pub(super) fn data_hint(file: &DataFile, iteration: usize, secret: &[String]) -> Option<String> {
    let texts = file.row_for(iteration)?.texts();
    let parts: Vec<String> = file
        .columns
        .iter()
        .take(HINT_COLUMNS)
        .map(|column| {
            let value = if secret.contains(column) {
                MASK.to_string()
            } else {
                cut_hint(texts.get(column).map_or("", String::as_str))
            };
            format!("{column} = {value}")
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// How many columns an iteration's label shows.
const HINT_COLUMNS: usize = 2;
/// The longest value in an iteration's label, ellipsis included.
const HINT_VALUE: usize = 24;

fn cut_hint(value: &str) -> String {
    if value.chars().count() <= HINT_VALUE {
        return value.to_string();
    }
    let mut out: String = value.chars().take(HINT_VALUE - 1).collect();
    out.push('…');
    out
}

impl DataShown {
    /// The data row iteration `iteration` ran with (see [`data_hint`]).
    pub(super) fn hint(&self, iteration: usize) -> Option<String> {
        data_hint(self.file.as_deref()?, iteration, &self.secret_columns)
    }

    /// The file's name, e.g. `users.csv`.
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn of(choice: &DataChoice, vars: Option<&VarContext>) -> DataShown {
        let name = choice.path.file_name().map_or_else(
            || choice.path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let (file, error) = match &choice.loaded {
            Ok(file) => (Some(Arc::clone(file)), None),
            Err(reason) => (None, Some(error_line(reason))),
        };
        let secret_columns = match (&file, vars) {
            (Some(file), Some(vars)) => file
                .columns
                .iter()
                .filter(|c| vars.is_secret(c))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        DataShown {
            name,
            file,
            error,
            secret_columns,
        }
    }

    /// `{name} · CSV · {n} rows`, or the name alone when it can't be used.
    fn info(&self) -> String {
        match &self.file {
            Some(file) => {
                let format = match file.format {
                    DataFormat::Csv => "CSV",
                    DataFormat::Json => "JSON",
                };
                format!("{} · {format} · {} rows", self.name, file.rows.len())
            }
            None => self.name.clone(),
        }
    }
}

/// `No rows in this file` stands alone; any other reason is prefixed.
fn error_line(reason: &str) -> String {
    if reason == DataFileError::NoRows.to_string() {
        reason.to_string()
    } else {
        format!("Can't use this file: {reason}")
    }
}

impl RunnerView {
    /// Ask for a data file and choose it for runner tab `tab`.
    fn choose_data_file(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        // The prompt can't filter by type: `load` refuses anything but
        // `.csv` and `.json`, and the error line says so.
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(e)) => {
                    let note = error_note(format!("Couldn't ask for a file: {e}"));
                    cx.update(|window, cx| window.push_notification(note, cx))
                        .ok();
                    None
                }
                // Cancelled.
                _ => None,
            };
            if let Some(path) = path {
                this.update(cx, |this, cx| {
                    this.model
                        .update(cx, |m, cx| m.set_run_data(tab, Some(path), cx));
                })
                .ok();
            }
        })
        .detach();
    }

    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view(cx) {
            view.preview_open = !view.preview_open;
        }
        cx.notify();
    }

    /// The data row, its error line and, when open, the preview.
    pub(super) fn render_data(
        &self,
        tab: TabId,
        data: Option<&DataShown>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (fg, muted) = (theme.foreground, theme.muted_foreground);
        let preview_open = self.views.get(&tab).is_some_and(|v| v.preview_open);
        let select = Button::new("runner-data-select")
            .small()
            .label("Select file…")
            .on_click(
                cx.listener(move |this, _, window, cx| this.choose_data_file(tab, window, cx)),
            );
        let chosen = data.map(|data| {
            let info: SharedString = data.info().into();
            let toggle = data.file.is_some().then(|| {
                h_flex()
                    .id("runner-data-preview-toggle")
                    .aria_label("Preview")
                    .aria_expanded(preview_open)
                    .test_support()
                    .flex_none()
                    .gap_1()
                    .cursor_pointer()
                    .text_color(fg)
                    .child(
                        Icon::new(if preview_open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall(),
                    )
                    .child("Preview")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx)))
            });
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(
                    div()
                        .id("runner-data-info")
                        .aria_label(info.clone())
                        .test_support()
                        .min_w_0()
                        .text_color(fg)
                        .truncate()
                        .child(info),
                )
                .children(toggle)
                .child(
                    icon_button("runner-data-clear", IconName::Close, "Clear Data File").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.model.update(cx, |m, cx| m.set_run_data(tab, None, cx));
                        }),
                    ),
                )
        });
        let error = data.and_then(|d| d.error.clone()).map(|line| {
            let line: SharedString = line.into();
            div()
                .id("runner-data-error")
                .aria_label(line.clone())
                .test_support()
                .text_xs()
                .text_color(muted)
                .child(line)
        });
        let preview = data
            .and_then(|d| d.file.as_deref())
            .filter(|_| preview_open)
            .map(|file| render_preview(file, data.map_or(&[][..], |d| &d.secret_columns), cx));
        v_flex()
            .gap_1()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child("Data")
                    .child(div().flex_none().child(select))
                    .children(chosen),
            )
            .children(error)
            .children(preview)
    }
}

/// The first rows as a table, header row = the column names. It scrolls
/// sideways; long cells are truncated.
fn render_preview(file: &DataFile, secret: &[String], cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (border, muted, fg) = (theme.border, theme.muted_foreground, theme.foreground);
    let cell = |text: String| {
        div()
            .w(px(CELL_WIDTH))
            .flex_none()
            .px_2()
            .py_0p5()
            .truncate()
            .child(text)
    };
    let header: SharedString = file.columns.join(" · ").into();
    let header_row = h_flex()
        .id("runner-data-preview-header")
        .aria_label(header)
        .test_support()
        .border_b_1()
        .border_color(border)
        .text_color(muted)
        .children(file.columns.iter().cloned().map(cell));
    let rows = file
        .rows
        .iter()
        .take(PREVIEW_ROWS)
        .enumerate()
        .map(|(ix, row)| {
            let texts: Vec<String> = file
                .columns
                .iter()
                .map(|c| {
                    if secret.contains(c) {
                        MASK.to_string()
                    } else {
                        row.0.get(c).map(value_text).unwrap_or_default()
                    }
                })
                .collect();
            let label: SharedString = texts.join(" · ").into();
            h_flex()
                .id(("runner-data-preview-row", ix))
                .aria_label(label)
                .test_support()
                .text_color(fg)
                .children(texts.into_iter().map(cell))
        });
    div()
        .id("runner-data-preview")
        .test_support()
        .max_w_full()
        .overflow_x_scroll()
        .border_1()
        .border_color(border)
        .rounded_sm()
        .text_xs()
        // As wide as its columns, so the box above has something to scroll.
        .child(
            v_flex()
                .flex_none()
                .min_w(px(CELL_WIDTH * file.columns.len() as f32))
                .child(header_row)
                .children(rows),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use zinne_core::data_file::{DataFile, DataFormat, DataRow};

    use super::data_hint;

    fn row(pairs: &[(&str, &str)]) -> DataRow {
        DataRow(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
                .collect(),
        )
    }

    #[test]
    fn data_hint_masks_secret() {
        let file = DataFile {
            format: DataFormat::Csv,
            columns: vec!["user".into(), "password".into(), "note".into()],
            rows: vec![
                row(&[("user", "ada"), ("password", "pw1"), ("note", "x")]),
                row(&[
                    ("user", "a-very-long-user-name-that-goes-on"),
                    ("password", "pw2"),
                    ("note", "y"),
                ]),
            ],
        };
        let secret = vec!["password".to_string()];
        assert_eq!(
            data_hint(&file, 0, &secret).as_deref(),
            Some("user = ada, password = ••••••")
        );
        let long = data_hint(&file, 1, &secret).unwrap();
        assert!(
            long.starts_with("user = a-very-long-user-name-t…,"),
            "{long}"
        );
        assert!(!long.contains("pw2"));
    }
}
