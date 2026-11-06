//! CSV and JSON data files for data-driven runs.

use indexmap::IndexMap;
use serde_json::Value;
use std::path::Path;

pub const DATA_FILE_LIMIT: u64 = 20 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataFormat {
    Csv,
    Json,
}

/// One row: column name → value. CSV values are `Value::String`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DataRow(pub IndexMap<String, Value>);

impl DataRow {
    /// `{{name}}` text for every column.
    pub fn texts(&self) -> IndexMap<String, String> {
        self.0
            .iter()
            .map(|(k, v)| (k.clone(), value_text(v)))
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DataFile {
    pub format: DataFormat,
    pub columns: Vec<String>,
    pub rows: Vec<DataRow>,
}

impl DataFile {
    /// Row for 0-based iteration `k`: `rows[min(k, len-1)]`; None when there are no rows.
    pub fn row_for(&self, k: usize) -> Option<&DataRow> {
        self.rows.get(k.min(self.rows.len().saturating_sub(1)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DataFileError {
    #[error("row {row} has {got} values but the header has {want}")]
    RowTooLong { row: usize, got: usize, want: usize },
    #[error("empty column name in the header")]
    EmptyColumnName,
    #[error("duplicate column name \"{0}\"")]
    DuplicateColumn(String),
    #[error("expected a JSON array of objects")]
    NotAnArray,
    #[error("item {0} is not an object")]
    ItemNotObject(usize),
    #[error("the file is larger than 20 MB")]
    TooLarge,
    #[error("the file is not valid UTF-8")]
    NotUtf8,
    #[error("unclosed quote in row {0}")]
    UnclosedQuote(usize),
    #[error("only .csv and .json files are supported")]
    UnsupportedExtension,
    #[error("invalid JSON: {0}")]
    InvalidJson(String),
    #[error("No rows in this file")]
    NoRows,
    #[error("{0}")]
    Io(String),
}

/// `{{name}}` text of a value: strings as-is, `null` empty, everything else compact JSON.
pub fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn parse(format: DataFormat, bytes: &[u8]) -> Result<DataFile, DataFileError> {
    let text = std::str::from_utf8(bytes).map_err(|_| DataFileError::NotUtf8)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match format {
        DataFormat::Csv => parse_csv(text),
        DataFormat::Json => parse_json(text),
    }
}

/// Format from the extension (case-insensitive), size check, read, parse.
pub fn load(path: &Path) -> Result<DataFile, DataFileError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let format = match ext.as_deref() {
        Some("csv") => DataFormat::Csv,
        Some("json") => DataFormat::Json,
        _ => return Err(DataFileError::UnsupportedExtension),
    };
    let meta = std::fs::metadata(path).map_err(|e| DataFileError::Io(e.to_string()))?;
    if meta.len() > DATA_FILE_LIMIT {
        return Err(DataFileError::TooLarge);
    }
    let bytes = std::fs::read(path).map_err(|e| DataFileError::Io(e.to_string()))?;
    parse(format, &bytes)
}

fn parse_json(text: &str) -> Result<DataFile, DataFileError> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| DataFileError::InvalidJson(e.to_string()))?;
    let Value::Array(items) = value else {
        return Err(DataFileError::NotAnArray);
    };
    let mut columns: Vec<String> = Vec::new();
    let mut rows = Vec::with_capacity(items.len());
    for (i, item) in items.into_iter().enumerate() {
        let Value::Object(map) = item else {
            return Err(DataFileError::ItemNotObject(i + 1));
        };
        let mut row = IndexMap::with_capacity(map.len());
        for (k, v) in map {
            if !columns.contains(&k) {
                columns.push(k.clone());
            }
            row.insert(k, v);
        }
        rows.push(DataRow(row));
    }
    if rows.is_empty() {
        return Err(DataFileError::NoRows);
    }
    Ok(DataFile {
        format: DataFormat::Json,
        columns,
        rows,
    })
}

/// RFC 4180 records. Blank lines are skipped; `\r\n`, `\n` and a lone `\r` end a record.
fn csv_records(text: &str) -> Result<Vec<Vec<String>>, DataFileError> {
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    // True once the current record has any content (a quote, a comma or a character).
    let mut started = false;
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' => {
                in_quotes = true;
                started = true;
            }
            ',' => {
                record.push(std::mem::take(&mut field));
                started = true;
            }
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if started {
                    record.push(std::mem::take(&mut field));
                    records.push(std::mem::take(&mut record));
                    started = false;
                }
            }
            _ => {
                field.push(c);
                started = true;
            }
        }
    }
    if in_quotes {
        return Err(DataFileError::UnclosedQuote(records.len().max(1)));
    }
    if started {
        record.push(field);
        records.push(record);
    }
    Ok(records)
}

fn parse_csv(text: &str) -> Result<DataFile, DataFileError> {
    let mut records = csv_records(text)?.into_iter();
    let Some(columns) = records.next() else {
        return Err(DataFileError::NoRows);
    };
    for (i, name) in columns.iter().enumerate() {
        if name.is_empty() {
            return Err(DataFileError::EmptyColumnName);
        }
        if columns[..i].contains(name) {
            return Err(DataFileError::DuplicateColumn(name.clone()));
        }
    }
    let mut rows = Vec::new();
    for (i, values) in records.enumerate() {
        if values.len() > columns.len() {
            return Err(DataFileError::RowTooLong {
                row: i + 1,
                got: values.len(),
                want: columns.len(),
            });
        }
        let mut values = values.into_iter();
        let row = columns
            .iter()
            .map(|c| (c.clone(), Value::String(values.next().unwrap_or_default())))
            .collect();
        rows.push(DataRow(row));
    }
    if rows.is_empty() {
        return Err(DataFileError::NoRows);
    }
    Ok(DataFile {
        format: DataFormat::Csv,
        columns,
        rows,
    })
}
