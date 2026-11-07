//! What a response body can be previewed as: an image drawn in the dock, or
//! an HTML page or PDF handed to the system viewer through a temp file.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageType {
    Png,
    Jpeg,
    Gif,
    Webp,
    Svg,
    Bmp,
    Ico,
    Tiff,
}

impl ImageType {
    /// `PNG`, `JPEG`, … as the caption shows it.
    pub fn name(self) -> &'static str {
        match self {
            ImageType::Png => "PNG",
            ImageType::Jpeg => "JPEG",
            ImageType::Gif => "GIF",
            ImageType::Webp => "WebP",
            ImageType::Svg => "SVG",
            ImageType::Bmp => "BMP",
            ImageType::Ico => "ICO",
            ImageType::Tiff => "TIFF",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preview {
    /// Drawn in the dock.
    Image(ImageType),
    /// Opened in the browser.
    Html,
    /// Opened in the system PDF viewer.
    Pdf,
}

impl Preview {
    /// The extension of the temp file a page or PDF is opened from.
    pub fn extension(self) -> &'static str {
        match self {
            Preview::Image(_) => "bin",
            Preview::Html => "html",
            Preview::Pdf => "pdf",
        }
    }
}

/// How `bytes` can be previewed. The leading bytes decide for the common
/// image formats and PDF, whatever the content type says; SVG, BMP, ICO,
/// TIFF and HTML need their content type.
pub fn preview_of(bytes: &[u8], content_type: Option<&str>) -> Option<Preview> {
    if bytes.is_empty() {
        return None;
    }
    if let Some(image) = sniff_image(bytes) {
        return Some(Preview::Image(image));
    }
    if bytes.starts_with(b"%PDF-") {
        return Some(Preview::Pdf);
    }
    let mime = content_type?
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "image/svg+xml" => Some(Preview::Image(ImageType::Svg)),
        "image/bmp" | "image/x-bmp" | "image/x-ms-bmp" => Some(Preview::Image(ImageType::Bmp)),
        "image/x-icon" | "image/vnd.microsoft.icon" => Some(Preview::Image(ImageType::Ico)),
        "image/tiff" => Some(Preview::Image(ImageType::Tiff)),
        "text/html" | "application/xhtml+xml" => Some(Preview::Html),
        "application/pdf" => Some(Preview::Pdf),
        _ => None,
    }
}

fn sniff_image(b: &[u8]) -> Option<ImageType> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageType::Png)
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageType::Jpeg)
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some(ImageType::Gif)
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(ImageType::Webp)
    } else {
        None
    }
}

/// Write `bytes` to a new file under `dir` (`response-<n>.<ext>`) and return
/// its `file://` URL. Each call gets its own file, so a page still loading
/// in the browser is never overwritten.
pub fn write_preview_file(dir: &Path, bytes: &[u8], preview: Preview) -> io::Result<String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir)?;
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "response-{stamp}-{}-{n}.{}",
        std::process::id(),
        preview.extension()
    );
    let path = dir.join(name);
    std::fs::write(&path, bytes)?;
    url::Url::from_file_path(&path)
        .map(String::from)
        .map_err(|()| io::Error::other(format!("not an absolute path: {}", path.display())))
}

/// Where previews are written: `<temp>/zinne-preview`.
pub fn preview_dir() -> PathBuf {
    std::env::temp_dir().join("zinne-preview")
}
