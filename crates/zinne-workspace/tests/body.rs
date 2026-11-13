use std::time::{Duration, Instant};

use zinne_workspace::body::{BodyDoc, BodyKind, Tok, format_size, status_line};

#[test]
fn pretty_prints_compact_json() {
    let doc = BodyDoc::build(
        br#"{"b":1,"a":[true,null,{}],"e":[]}"#,
        Some("application/json"),
    );
    assert_eq!(doc.kind(), BodyKind::Json);
    assert_eq!(
        doc.text(),
        "{\n  \"b\": 1,\n  \"a\": [\n    true,\n    null,\n    {}\n  ],\n  \"e\": []\n}"
    );
    assert_eq!(doc.line_count(), 9);
    assert_eq!(doc.line(1), "  \"b\": 1,");
    // Sniffed without a content type.
    assert_eq!(BodyDoc::build(b"[1,2]", None).kind(), BodyKind::Json);
    // Already multi-line: kept byte for byte, CRLF handled.
    let original = "{\r\n \"a\":1\r\n}\r\n";
    let doc = BodyDoc::build(original.as_bytes(), Some("application/json"));
    assert_eq!(doc.text(), original);
    assert_eq!(doc.line_count(), 3);
    assert_eq!(doc.line(1), " \"a\":1");
    // Compact with a trailing newline (common) is still pretty-printed.
    for body in ["{\"a\":[1,2]}\n", "{\"a\":[1,2]}\r\n"] {
        let doc = BodyDoc::build(body.as_bytes(), Some("application/json"));
        assert_eq!(
            doc.text(),
            "{\n  \"a\": [\n    1,\n    2\n  ]\n}",
            "{body:?}"
        );
    }
    // A short first line over one giant compact line is not "formatted".
    let long = format!("{{\"k\":[{}]}}", vec!["1"; 3000].join(","));
    let doc = BodyDoc::build(format!("[\n{long}]").as_bytes(), None);
    assert!(doc.line_count() > 3000);
    assert!((0..doc.line_count()).all(|i| doc.line(i).len() < 4096));
    // Edge cases: unicode, empty containers with whitespace, scalars, outer whitespace.
    let doc = BodyDoc::build("{\"k\":\"é😀\\u00e9\"}".as_bytes(), None);
    assert_eq!(doc.line(1), "  \"k\": \"é😀\\u00e9\"");
    assert_eq!(BodyDoc::build(b"{ }", None).text(), "{}");
    assert_eq!(BodyDoc::build(b"[ \t ]", None).text(), "[]");
    assert_eq!(BodyDoc::build(b"  42 ", None).text(), "42");
    assert_eq!(
        BodyDoc::build(b" \n{\"a\":1} \n", None).text(),
        "{\n  \"a\": 1\n}"
    );
    // Escapes and structural characters inside strings survive.
    let doc = BodyDoc::build(br#"{"k":"a\"{,}:[ ]\\"}"#, None);
    assert_eq!(doc.line(1), r#"  "k": "a\"{,}:[ ]\\""#);
}

#[test]
fn body_doc_handles_binary_empty_and_invalid_utf8() {
    let empty = BodyDoc::build(b"", Some("application/json"));
    assert_eq!(empty.kind(), BodyKind::Empty);
    assert_eq!(empty.line_count(), 0);
    assert_eq!(empty.text(), "");
    assert_eq!(
        BodyDoc::build(&[0xff, 0xfe, 0x41], None).kind(),
        BodyKind::Binary
    );
    assert_eq!(
        BodyDoc::build(b"ab\0cd", Some("text/plain")).kind(),
        BodyKind::Binary
    );
    let text = BodyDoc::build(b"hello\nworld", Some("text/plain"));
    assert_eq!(text.kind(), BodyKind::Text);
    assert_eq!(text.line_count(), 2);
    assert_eq!(text.line(1), "world");
    // JSON content type with a broken body stays Json, text untouched.
    let bad = BodyDoc::build(b"{oops", Some("application/json"));
    assert_eq!(bad.kind(), BodyKind::Json);
    assert_eq!(bad.text(), "{oops");
    // Trailing newline does not add a phantom line.
    assert_eq!(BodyDoc::build(b"a\n", None).line_count(), 1);
}

#[test]
fn spans_mark_keys_strings_numbers() {
    let doc = BodyDoc::build(br#"{"a":"x","n":-1.5e3,"t":true,"z":null}"#, None);
    let line = doc.line(1);
    let spans = doc.spans(1);
    assert_eq!(line, r#"  "a": "x","#);
    assert_eq!(spans[0], (2..5, Tok::Key));
    assert_eq!(spans[1], (5..6, Tok::Punct));
    assert_eq!(spans[2], (7..10, Tok::String));
    assert_eq!(spans[3], (10..11, Tok::Punct));
    assert_eq!(doc.spans(2)[2], (7..13, Tok::Number));
    assert_eq!(doc.spans(3)[2].1, Tok::Bool);
    assert_eq!(doc.spans(4)[2].1, Tok::Null);
    let text = BodyDoc::build(b"plain text", Some("text/plain"));
    assert_eq!(text.spans(0), vec![(0..10, Tok::Plain)]);
}

#[test]
fn spans_never_split_chars_on_malformed_lines() {
    let doc = BodyDoc::build(
        "{oops\n é \"a\\é\n\"é: €".as_bytes(),
        Some("application/json"),
    );
    for i in 0..doc.line_count() {
        let line = doc.line(i);
        for (r, _) in doc.spans(i) {
            assert!(line.get(r.clone()).is_some(), "line {i} range {r:?}");
        }
    }
}

#[test]
fn line_strips_one_ending_only() {
    let doc = BodyDoc::build(b"a\r\r\nb\r", Some("text/plain"));
    assert_eq!(doc.line(0), "a\r");
    assert_eq!(doc.line(1), "b");
}

#[test]
fn search_crlf() {
    let doc = BodyDoc::build(b"foo\r\nbar foo\r\n", Some("text/plain"));
    assert_eq!(doc.search("FOO", false), vec![(0, 0..3), (1, 4..7)]);
}

#[test]
fn search_finds_all_case_insensitive() {
    let doc = BodyDoc::build(b"Foo bar foo\nxFOOx\nnothing", Some("text/plain"));
    assert_eq!(
        doc.search("foo", false),
        vec![(0, 0..3), (0, 8..11), (1, 1..4)]
    );
    assert_eq!(doc.search("foo", true), vec![(0, 8..11)]);
    assert!(doc.search("", false).is_empty());
    assert!(doc.search("zzz", false).is_empty());
}

#[test]
fn format_size_cases() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(251), "251 B");
    assert_eq!(format_size(1229), "1.2 KB");
    assert_eq!(format_size(1_048_575), "1.0 MB");
    assert_eq!(format_size(52_428_800), "50.0 MB");
}

#[test]
fn status_line_format() {
    assert_eq!(
        status_line(200, "OK", Duration::from_millis(42), 1229),
        "200 OK · 42 ms · 1.2 KB"
    );
}

#[test]
#[ignore]
fn fifty_mb_compact_json_with_trailing_newline_is_split() {
    let mut s = String::from("[");
    let mut i = 0u64;
    while s.len() < 50 * 1024 * 1024 {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(r#"{{"id":{i},"name":"item {i}","ok":true}}"#));
        i += 1;
    }
    s.push_str("]\n");
    let start = Instant::now();
    let doc = BodyDoc::build(s.as_bytes(), Some("application/json"));
    let build = start.elapsed();
    eprintln!(
        "build 50 MB (trailing newline): {build:?}, {} lines",
        doc.line_count()
    );
    assert!(doc.line_count() > 1000);
    assert!(build < Duration::from_secs(3), "build took {build:?}");
}

#[test]
#[ignore]
fn fifty_mb_json_indexes_off_thread() {
    let mut s = String::from("[");
    let mut i = 0u64;
    while s.len() < 50 * 1024 * 1024 {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(
            r#"{{"id":{i},"name":"item {i}","tags":["a","b"],"ok":true}}"#
        ));
        i += 1;
    }
    s.push(']');
    let bytes = s.into_bytes();
    let start = Instant::now();
    let doc = std::thread::spawn(move || BodyDoc::build(&bytes, Some("application/json")))
        .join()
        .unwrap();
    let build = start.elapsed();
    eprintln!("build 50 MB: {build:?}, {} lines", doc.line_count());
    assert_eq!(doc.kind(), BodyKind::Json);
    assert!(build < Duration::from_secs(3), "build took {build:?}");
    let n = doc.line_count();
    let start = Instant::now();
    let mut total = 0;
    for k in 0..10_000usize {
        total += doc.line(k.wrapping_mul(2_654_435_761) % n).len();
    }
    let avg = start.elapsed() / 10_000;
    eprintln!("line(i) avg: {avg:?} ({total})");
    assert!(avg < Duration::from_micros(1), "line(i) avg {avg:?}");
}

#[test]
fn prefix_spans_lex_only_the_clipped_part() {
    // One huge JSON string value stays a single line after re-indenting.
    let big = format!(r#"{{"k":"{}é"}}"#, "x".repeat(5000));
    let doc = BodyDoc::build(big.as_bytes(), None);
    let full = doc.line(1);
    assert!(full.len() > 5000);
    let prefix = doc.line_prefix(1, 100);
    assert_eq!(prefix, &full[..100]);
    let spans = doc.spans_prefix(1, 100);
    assert_eq!(spans[0], (2..5, Tok::Key));
    assert!(spans.iter().all(|(r, _)| r.end <= 100));
    // The cut never splits a char: `é` is two bytes at 5008..5010.
    assert_eq!(doc.line_prefix(1, 5009).len(), 5008);
    // A short line is returned whole.
    assert_eq!(doc.line_prefix(0, 100), "{");
    assert_eq!(doc.spans_prefix(0, 100), doc.spans(0));
    let text = BodyDoc::build(b"plain text", Some("text/plain"));
    assert_eq!(text.spans_prefix(0, 5), vec![(0..5, Tok::Plain)]);
}

#[test]
fn line_start_is_the_byte_offset_of_each_line() {
    let doc = BodyDoc::build(b"ab\r\ncd\nef", None);
    assert_eq!(doc.line_start(0), 0);
    assert_eq!(doc.line_start(1), 4);
    assert_eq!(doc.line_start(2), 7);
}
