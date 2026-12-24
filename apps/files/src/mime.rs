//! The installed applications that open a file: what `flat` wrote in
//! `/arcane/menu` has the types each one opens; a file's types are by its
//! ending.

use alloc::string::String;
use alloc::vec::Vec;

use crate::kinds::{join, Kind};
use crate::Os;

const MENU: &str = "/arcane/menu";
/// The most of an entry that is read (`FILE_MAX` in jinxed/src/launchers.rs).
const ENTRY: usize = 16 << 10;

/// Endings, and the names of the type (each program knows its own), the
/// usual one first.
const TYPES: [(&str, &str); 62] = [
    ("pdf", "application/pdf"),
    ("svg", "image/svg+xml"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("tif tiff", "image/tiff"),
    ("ico", "image/vnd.microsoft.icon image/x-icon"),
    ("avif", "image/avif"),
    ("heic", "image/heic image/heif"),
    ("jxl", "image/jxl"),
    ("xcf", "image/x-xcf"),
    ("psd", "image/vnd.adobe.photoshop image/x-psd"),
    ("kra", "application/x-krita"),
    ("ora", "image/openraster"),
    ("blend", "application/x-blender"),
    ("stl", "model/stl"),
    ("png", "image/png"),
    ("jpg jpeg", "image/jpeg"),
    ("bmp", "image/bmp image/x-bmp image/x-ms-bmp"),
    ("mp3", "audio/mpeg audio/mp3 audio/x-mp3"),
    ("ogg oga", "audio/ogg audio/x-vorbis+ogg application/ogg"),
    ("opus", "audio/opus audio/x-opus+ogg audio/ogg"),
    ("flac", "audio/flac audio/x-flac"),
    ("m4a", "audio/mp4 audio/x-m4a"),
    ("aac", "audio/aac"),
    ("wav", "audio/x-wav audio/wav audio/vnd.wave"),
    ("mid midi", "audio/midi audio/x-midi"),
    ("mp4 m4v", "video/mp4 video/x-m4v"),
    ("mkv", "video/x-matroska"),
    ("webm", "video/webm"),
    ("avi", "video/x-msvideo video/avi"),
    ("mov", "video/quicktime"),
    ("ogv", "video/ogg application/ogg"),
    ("mpg mpeg", "video/mpeg"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("odp", "application/vnd.oasis.opendocument.presentation"),
    ("odg", "application/vnd.oasis.opendocument.graphics"),
    ("doc", "application/msword"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("xls", "application/vnd.ms-excel"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("ppt", "application/vnd.ms-powerpoint"),
    ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("rtf", "application/rtf text/rtf"),
    ("epub", "application/epub+zip"),
    ("djvu", "image/vnd.djvu image/x-djvu"),
    ("cbz", "application/vnd.comicbook+zip application/x-cbz"),
    ("zip", "application/zip application/x-zip-compressed"),
    ("7z", "application/x-7z-compressed"),
    ("tar", "application/x-tar"),
    ("gz", "application/gzip application/x-gzip"),
    ("tgz", "application/x-compressed-tar"),
    ("xz", "application/x-xz"),
    ("rar", "application/vnd.rar application/x-rar"),
    ("torrent", "application/x-bittorrent"),
    ("kdbx", "application/x-keepass2"),
    ("html htm", "text/html application/xhtml+xml"),
    ("md", "text/markdown text/x-markdown text/plain"),
    ("csv", "text/csv text/plain"),
    ("json", "application/json text/plain"),
    ("xml", "application/xml text/xml text/plain"),
    ("py", "text/x-python text/plain"),
];

/// The names of the type of the file `name`; "" if it is not known.
fn types(name: &str) -> &'static str {
    let end = name.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_ascii_lowercase());
    let known = TYPES.iter().find(|(ends, _)| ends.split(' ').any(|e| e == end)).map(|t| t.1);
    known.unwrap_or(if Kind::of(name, false) == Kind::Text { "text/plain" } else { "" })
}

/// An installed application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    /// What `flat open` calls it.
    pub entry: String,
    pub name: String,
    /// The types it opens, a space between.
    opens: String,
}

impl App {
    pub fn opens(&self, file: &str) -> bool {
        types(file).split(' ').any(|t| {
            let all = t.split('/').next().unwrap_or("");
            self.opens.split(' ').any(|o| !t.is_empty() && (o == t || o.strip_suffix("/*") == Some(all)))
        })
    }
}

/// The names in the menu: applications come and go with them.
pub fn entries(os: &mut impl Os) -> Vec<String> {
    os.list(MENU).unwrap_or_default()
}

pub fn read(os: &mut impl Os, entries: &[String]) -> Vec<App> {
    let mut app = |entry: &String| {
        let text = String::from_utf8(os.read_at(&join(MENU, entry), 0, ENTRY)?).ok()?;
        let get = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)).map(String::from);
        Some(App { entry: entry.clone(), name: get("name ")?, opens: get("opens ")? })
    };
    entries.iter().filter_map(&mut app).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_opens_what() {
        let app = |opens: &str| App { entry: "a.B".into(), name: "B".into(), opens: opens.into() };
        for (opens, file, yes) in [
            ("application/pdf image/*", "a.PDF", true),
            ("application/pdf image/*", "x.webp", true),
            ("application/pdf image/*", "x.mp3", false),
            ("text/plain", "notes.rs", true),
            ("text/plain", "notes", false),
            ("application/x-gzip", "a.tar.gz", true),
            ("audio/mp3", "a.mp3", true),
            ("/* *", "a.unknown", false),
            ("", "a.pdf", false),
        ] {
            assert_eq!(app(opens).opens(file), yes, "{opens}: {file}");
        }
        assert!(TYPES.iter().all(|(e, t)| !e.is_empty() && t.split(' ').all(|t| t.split('/').count() == 2)));
    }
}
