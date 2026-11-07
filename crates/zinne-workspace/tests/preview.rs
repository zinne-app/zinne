use serde_json::json;
use zinne_workspace::json_filter::{Filtered, filter, normalize};
use zinne_workspace::preview::{ImageType, Preview, preview_of, write_preview_file};

#[test]
fn sniffs_images_and_pdf_whatever_the_content_type() {
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    assert_eq!(
        preview_of(png, Some("application/octet-stream")),
        Some(Preview::Image(ImageType::Png))
    );
    assert_eq!(
        preview_of(&[0xFF, 0xD8, 0xFF, 0xE0], None),
        Some(Preview::Image(ImageType::Jpeg))
    );
    assert_eq!(
        preview_of(b"GIF89a....", None),
        Some(Preview::Image(ImageType::Gif))
    );
    assert_eq!(
        preview_of(b"RIFF\x10\0\0\0WEBPVP8 ", None),
        Some(Preview::Image(ImageType::Webp))
    );
    assert_eq!(preview_of(b"%PDF-1.7\n", None), Some(Preview::Pdf));
    // RIFF that is not WebP (e.g. WAV) is not an image.
    assert_eq!(preview_of(b"RIFF\x10\0\0\0WAVEfmt ", None), None);
}

#[test]
fn content_type_decides_for_text_and_weak_formats() {
    let ct = |c: &str| preview_of(b"<x/>", Some(c));
    assert_eq!(
        ct("image/svg+xml; charset=utf-8"),
        Some(Preview::Image(ImageType::Svg))
    );
    assert_eq!(ct("TEXT/HTML; charset=utf-8"), Some(Preview::Html));
    assert_eq!(ct("application/xhtml+xml"), Some(Preview::Html));
    assert_eq!(ct("image/bmp"), Some(Preview::Image(ImageType::Bmp)));
    assert_eq!(
        ct("image/vnd.microsoft.icon"),
        Some(Preview::Image(ImageType::Ico))
    );
    assert_eq!(ct("image/tiff"), Some(Preview::Image(ImageType::Tiff)));
    assert_eq!(ct("application/pdf"), Some(Preview::Pdf));
    // HTML without its content type stays text; JSON and plain text have none.
    assert_eq!(preview_of(b"<html></html>", None), None);
    assert_eq!(ct("application/json"), None);
    assert_eq!(ct("text/plain"), None);
    // An empty body previews as nothing.
    assert_eq!(preview_of(b"", Some("image/png")), None);
}

#[test]
fn preview_file_is_written_and_returned_as_file_url() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_preview_file(dir.path(), b"<p>hi</p>", Preview::Html).unwrap();
    let b = write_preview_file(dir.path(), b"%PDF-1.4", Preview::Pdf).unwrap();
    assert!(a.starts_with("file://") && a.ends_with(".html"), "{a}");
    assert!(b.ends_with(".pdf"), "{b}");
    assert_ne!(a, b);
    let path = url::Url::parse(&a).unwrap().to_file_path().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"<p>hi</p>");
    // A missing directory is created.
    let nested = dir.path().join("x/y");
    write_preview_file(&nested, b"x", Preview::Html).unwrap();
    assert!(nested.is_dir());
}

#[test]
fn filter_normalizes_the_leading_dollar() {
    assert_eq!(normalize("  "), None);
    assert_eq!(normalize("$.a").as_deref(), Some("$.a"));
    assert_eq!(normalize(".a[0]").as_deref(), Some("$.a[0]"));
    assert_eq!(normalize("[0]").as_deref(), Some("$[0]"));
    assert_eq!(normalize(" items[*].id ").as_deref(), Some("$.items[*].id"));
}

#[test]
fn filter_returns_matches_as_a_pretty_array() {
    let v = json!({"items": [{"id": 1, "tag": "a"}, {"id": 2, "tag": "b"}], "next": null});
    assert_eq!(
        filter(&v, "items[*].id"),
        Ok(Filtered {
            count: 2,
            text: "[\n  1,\n  2\n]".into()
        })
    );
    // Filter expressions and recursive descent (RFC 9535).
    let f = filter(&v, "$.items[?@.id > 1].tag").unwrap();
    assert_eq!(f.text, "[\n  \"b\"\n]");
    assert_eq!(filter(&v, "$..id").unwrap().count, 2);
    // Keys keep their order in objects.
    let f = filter(&json!({"z": {"b": 1, "a": 2}}), "z").unwrap();
    assert_eq!(f.text, "[\n  {\n    \"b\": 1,\n    \"a\": 2\n  }\n]");
    // No match is an empty array, not an error.
    assert_eq!(
        filter(&v, "$.missing"),
        Ok(Filtered {
            count: 0,
            text: "[]".into()
        })
    );
    // A bad path is an error with the parser's message.
    assert!(filter(&v, "$.items[").is_err());
}
