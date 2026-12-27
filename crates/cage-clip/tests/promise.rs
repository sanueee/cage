//! The crate promises to read pictures only and to never write the clipboard.
//! Nothing at run time could prove that on a build machine, so the source is
//! checked for every call that would break the promise.

use std::{fs, path::Path};

/// Compared without regard to case.
const FORBIDDEN: &[&str] = &[
    // arboard
    "get_text",
    "set_text",
    "get_html",
    "set_html",
    "set_image",
    "file_list",
    ".get()",
    ".set()",
    // macOS
    "stringForType",
    "propertyListForType",
    "pasteboardItems",
    "readObjects",
    "readFile",
    "NSPasteboardTypeString",
    "NSPasteboardTypeHTML",
    "public.utf8",
    "public.utf16",
    "public.text",
    "public.plain-text",
    "public.html",
    "public.rtf",
    "public.file-url",
    "setData",
    "setString",
    "setPropertyList",
    "writeObjects",
    "writeFile",
    "declareTypes",
    "addTypes",
    "prepareForNewContents",
    // Windows
    "CF_TEXT",
    "CF_OEMTEXT",
    "CF_UNICODETEXT",
    "CF_HDROP",
    "Unicode",
    "HTML Format",
    "get_string",
    "get_clipboard",
    "set_clipboard",
    "Setter",
    "raw::set",
    "raw::empty",
    "EmptyClipboard",
    // any system
    "clear",
    "Command",
    "unsafe",
];

#[test]
fn source_has_no_way_to_read_text_or_to_write() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut checked = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let source = fs::read_to_string(&path).unwrap().to_lowercase();
        for word in FORBIDDEN {
            assert!(!source.contains(&word.to_lowercase()), "{} mentions {word}", path.display());
        }
        checked.push(path.file_name().unwrap().to_owned());
    }
    assert!(checked.iter().any(|name| name == "image.rs"), "the clipboard code moved: {checked:?}");
}
