//! ComicInfo.xml inside comic archives (the de-facto comic metadata standard): CBZ
//! (ZIP), CBR (RAR) and CB7 (7z), by the container the file really is.

use super::{
    archive::{self, Container},
    xml, zip_entry_text, Signal, MAX_ENTRY_BYTES, SOURCE_COMICINFO,
};
use std::path::Path;

/// ComicInfo fields we read: (element, signal key).
const FIELDS: &[(&str, &str)] = &[
    ("series", "series"),
    ("volume", "volume"),
    ("number", "issue"),
    ("count", "issue_count"),
    ("publisher", "publisher"),
    ("imprint", "imprint"),
    ("year", "year"),
    ("writer", "writer"),
    ("title", "title"),
    ("seriesgroup", "series_group"),
];

fn is_comicinfo(name: &str) -> bool {
    name.rsplit('/')
        .next()
        .unwrap_or(name)
        .eq_ignore_ascii_case("comicinfo.xml")
}

/// Signals from the `ComicInfo.xml` of the comic archive at `path` (none if it has no
/// such file).
pub(crate) fn extract(path: &Path) -> Result<Vec<Signal>, String> {
    let container = archive::sniff(path).map_err(|e| e.to_string())?;
    let text = match container {
        // Unknown magic: try it as a ZIP (data before the archive, e.g. self-extracting
        // files, still has a readable directory at the end).
        None | Some(Container::Zip) => zip_entry_text(path, is_comicinfo)?,
        Some(container) => {
            let entries = archive::list(path, container).map_err(|e| e.to_string())?;
            match entries.iter().find(|e| is_comicinfo(&e.name)) {
                None => None,
                Some(entry) => {
                    let (bytes, _) =
                        archive::read(path, container, &entry.name, MAX_ENTRY_BYTES, None)
                            .map_err(|e| e.to_string())?;
                    Some(String::from_utf8_lossy(&bytes).into_owned())
                }
            }
        }
    };
    Ok(text.map(|text| parse(&text)).unwrap_or_default())
}

pub(crate) fn parse(text: &str) -> Vec<Signal> {
    let Ok(elements) = xml::elements(text) else {
        return Vec::new();
    };
    let mut signals = Vec::new();
    for (element, key) in FIELDS {
        let Some(found) = elements.iter().find(|e| e.name == *element) else {
            continue;
        };
        let value = found.text.trim();
        // ComicInfo uses -1 / 0 for "unknown" numbers.
        if value.is_empty() || value == "-1" || (value == "0" && *key != "issue") {
            continue;
        }
        signals.push(Signal::new(SOURCE_COMICINFO, key, value, 0.95));
    }
    signals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_known_fields() {
        let signals = parse(
            r#"<?xml version="1.0"?>
            <ComicInfo xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
              <Title>Days Gone Bye</Title><Series>The Walking Dead</Series>
              <Number>1</Number><Volume>-1</Volume><Year>2004</Year>
              <Writer>Robert Kirkman</Writer><Publisher>Image</Publisher>
            </ComicInfo>"#,
        );
        let get = |key: &str| {
            signals
                .iter()
                .find(|s| s.key == key)
                .map(|s| s.value.as_str())
        };
        assert_eq!(get("series"), Some("The Walking Dead"));
        assert_eq!(get("issue"), Some("1"));
        assert_eq!(get("volume"), None);
        assert_eq!(get("publisher"), Some("Image"));
        assert_eq!(get("writer"), Some("Robert Kirkman"));
        assert_eq!(get("year"), Some("2004"));
        assert_eq!(get("title"), Some("Days Gone Bye"));
    }
}
