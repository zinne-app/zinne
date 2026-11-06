use serde_json::json;
use zinne_core::data_file::{DATA_FILE_LIMIT, DataFile, DataFileError, DataFormat, load, parse};

fn csv(s: &str) -> Result<DataFile, DataFileError> {
    parse(DataFormat::Csv, s.as_bytes())
}

fn json(s: &str) -> Result<DataFile, DataFileError> {
    parse(DataFormat::Json, s.as_bytes())
}

fn msg(r: Result<DataFile, DataFileError>) -> String {
    r.unwrap_err().to_string()
}

#[test]
fn csv_basic() {
    let f = csv("user,pass\na,1\nb,2\n").unwrap();
    assert_eq!(f.format, DataFormat::Csv);
    assert_eq!(f.columns, vec!["user", "pass"]);
    assert_eq!(f.rows.len(), 2);
    assert_eq!(f.rows[0].0["user"], json!("a"));
    assert_eq!(f.rows[1].texts()["pass"], "2");
}

#[test]
fn csv_quotes_commas_newlines() {
    let f = csv("name,note\n\"Doe, J\",\"say \"\"hi\"\"\nline2\"\n").unwrap();
    assert_eq!(f.rows.len(), 1);
    assert_eq!(f.rows[0].texts()["name"], "Doe, J");
    assert_eq!(f.rows[0].texts()["note"], "say \"hi\"\nline2");
}

#[test]
fn csv_bom_crlf_non_ascii() {
    let f = csv("\u{feff}city\r\nHà Nội\r\n").unwrap();
    assert_eq!(f.columns, vec!["city"]);
    assert_eq!(f.rows.len(), 1);
    assert_eq!(f.rows[0].texts()["city"], "Hà Nội");
}

#[test]
fn csv_trailing_newline_ignored() {
    assert_eq!(csv("a\n1\n\n").unwrap().rows.len(), 1);
}

#[test]
fn csv_short_row_padded() {
    let f = csv("a,b\n1\n").unwrap();
    assert_eq!(f.rows[0].texts()["b"], "");
}

#[test]
fn csv_long_row_errors() {
    assert_eq!(
        msg(csv("a,b\n1,2,3\n")),
        "row 1 has 3 values but the header has 2"
    );
}

#[test]
fn csv_empty_header() {
    assert_eq!(msg(csv("a,,c\n1,2,3\n")), "empty column name in the header");
}

#[test]
fn csv_duplicate_header() {
    assert_eq!(msg(csv("a,a\n1,2\n")), "duplicate column name \"a\"");
}

#[test]
fn csv_unclosed_quote() {
    assert_eq!(msg(csv("a\n\"x\n")), "unclosed quote in row 1");
}

#[test]
fn csv_header_only_no_rows() {
    assert_eq!(csv("a,b\n"), Err(DataFileError::NoRows));
    assert_eq!(csv(""), Err(DataFileError::NoRows));
    assert_eq!(DataFileError::NoRows.to_string(), "No rows in this file");
}

#[test]
fn csv_invalid_utf8() {
    let e = parse(DataFormat::Csv, &[0x61, 0x0a, 0xff, 0x0a]).unwrap_err();
    assert_eq!(e.to_string(), "the file is not valid UTF-8");
}

#[test]
fn csv_column_with_space() {
    let f = csv("user name\nx\n").unwrap();
    assert_eq!(f.columns, vec!["user name"]);
    assert_eq!(f.rows[0].texts()["user name"], "x");
}

#[test]
fn json_typed_values() {
    let f = json(r#"[{"s":"x","n":2,"b":true,"z":null,"o":{"k":1}}]"#).unwrap();
    assert_eq!(f.format, DataFormat::Json);
    assert_eq!(f.columns, vec!["s", "n", "b", "z", "o"]);
    let t = f.rows[0].texts();
    assert_eq!(t["s"], "x");
    assert_eq!(t["n"], "2");
    assert_eq!(t["b"], "true");
    assert_eq!(t["z"], "");
    assert_eq!(t["o"], "{\"k\":1}");
    assert_eq!(f.rows[0].0["n"], json!(2));
}

#[test]
fn json_columns_union_in_first_appearance_order() {
    let f = json(r#"[{"a":1,"b":2},{"c":3,"a":4}]"#).unwrap();
    assert_eq!(f.columns, vec!["a", "b", "c"]);
}

#[test]
fn json_bom_stripped() {
    assert_eq!(json("\u{feff}[{\"a\":1}]").unwrap().rows.len(), 1);
}

#[test]
fn json_not_array() {
    assert_eq!(msg(json(r#"{"a":1}"#)), "expected a JSON array of objects");
}

#[test]
fn json_item_not_object() {
    assert_eq!(msg(json(r#"[{"a":1}, 3]"#)), "item 2 is not an object");
}

#[test]
fn json_empty_array() {
    assert_eq!(json("[]"), Err(DataFileError::NoRows));
}

#[test]
fn json_invalid() {
    assert!(msg(json("[{")).starts_with("invalid JSON: "));
}

#[test]
fn row_for_reuses_last() {
    let f = csv("a\nx\ny\n").unwrap();
    assert_eq!(f.row_for(0), Some(&f.rows[0]));
    assert_eq!(f.row_for(5), Some(&f.rows[1]));
    let empty = DataFile {
        format: DataFormat::Csv,
        columns: vec![],
        rows: vec![],
    };
    assert_eq!(empty.row_for(0), None);
}

#[test]
fn load_by_extension_and_limit() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("x.CSV");
    std::fs::write(&p, "a\n1\n").unwrap();
    assert_eq!(load(&p).unwrap().format, DataFormat::Csv);

    let j = dir.path().join("x.json");
    std::fs::write(&j, "[{\"a\":1}]").unwrap();
    assert_eq!(load(&j).unwrap().format, DataFormat::Json);

    let t = dir.path().join("x.txt");
    std::fs::write(&t, "a\n1\n").unwrap();
    assert_eq!(
        load(&t).unwrap_err().to_string(),
        "only .csv and .json files are supported"
    );

    let big = dir.path().join("big.csv");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(DATA_FILE_LIMIT + 1).unwrap();
    assert_eq!(
        load(&big).unwrap_err().to_string(),
        "the file is larger than 20 MB"
    );

    let missing = dir.path().join("nope.csv");
    assert!(matches!(load(&missing), Err(DataFileError::Io(_))));
}
