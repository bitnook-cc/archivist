//! ComicInfo.xml inside CBZ archives (the de-facto comic metadata standard).
//! CBR (RAR) and CB7 (7-Zip) are not read yet.
// TODO: CBR/CB7 support needs RAR/7z readers (design §12, open question 4).

use super::{xml, zip_entry_text, Signal, SOURCE_COMICINFO};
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

/// Signals from the `ComicInfo.xml` of the CBZ at `path` (none if it has no such file).
pub(crate) fn extract(path: &Path) -> Result<Vec<Signal>, String> {
    let Some(text) = zip_entry_text(path, |name| {
        name.rsplit('/')
            .next()
            .unwrap_or(name)
            .eq_ignore_ascii_case("comicinfo.xml")
    })?
    else {
        return Ok(Vec::new());
    };
    Ok(parse(&text))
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
