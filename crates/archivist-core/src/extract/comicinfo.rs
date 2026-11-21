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
    ("title", "title"),
    ("seriesgroup", "series_group"),
    ("format", "format"),
    ("agerating", "age_rating"),
    ("languageiso", "language"),
];

/// Comma-separated ComicInfo lists: (element, signal key), one signal per value (tags,
/// design §4.2). Penciller, inker and colorist are all the item's artists.
const LISTS: &[(&str, &str)] = &[
    ("writer", "writer"),
    ("genre", "genre"),
    ("penciller", "artist"),
    ("inker", "artist"),
    ("colorist", "artist"),
    ("characters", "characters"),
    ("teams", "team"),
    ("storyarc", "story_arc"),
];

/// Values of one list element kept at most.
const MAX_LIST_VALUES: usize = 50;

/// `"Horror, Mystery; Drama"` → `["Horror", "Mystery", "Drama"]`: split on commas and
/// semicolons, trimmed, without repeats (case-insensitive) or empty parts.
pub(crate) fn split_list(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split([',', ';']) {
        let part = part.split_whitespace().collect::<Vec<_>>().join(" ");
        if part.is_empty() || out.iter().any(|o| o.eq_ignore_ascii_case(&part)) {
            continue;
        }
        out.push(part);
        if out.len() == MAX_LIST_VALUES {
            break;
        }
    }
    out
}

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
    for (element, key) in LISTS {
        for found in elements.iter().filter(|e| e.name == *element) {
            for value in split_list(&found.text) {
                let duplicate = signals
                    .iter()
                    .any(|s| s.key == *key && s.value.eq_ignore_ascii_case(&value));
                if !duplicate {
                    signals.push(Signal::new(SOURCE_COMICINFO, key, &value, 0.95));
                }
            }
        }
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

    #[test]
    fn reads_lists_as_one_signal_per_value() {
        let signals = parse(
            r#"<ComicInfo>
              <Series>Hellblazer</Series>
              <Genre>Horror, Supernatural;  horror , Mystery</Genre>
              <Writer>Jamie Delano, Garth Ennis</Writer>
              <Penciller>John Ridgway</Penciller><Inker>Alfredo Alcala</Inker>
              <Colorist>Tom Ziuko, John Ridgway</Colorist>
              <Characters>John Constantine, Chas Chandler</Characters>
              <Teams>Justice League Dark</Teams>
              <StoryArc>Dangerous Habits</StoryArc>
              <Imprint>Vertigo</Imprint><Format>TPB</Format>
              <AgeRating>Mature 17+</AgeRating><LanguageISO>en</LanguageISO>
            </ComicInfo>"#,
        );
        let all = |key: &str| -> Vec<&str> {
            signals
                .iter()
                .filter(|s| s.key == key)
                .map(|s| s.value.as_str())
                .collect()
        };
        assert_eq!(all("genre"), ["Horror", "Supernatural", "Mystery"]);
        assert_eq!(all("writer"), ["Jamie Delano", "Garth Ennis"]);
        assert_eq!(
            all("artist"),
            ["John Ridgway", "Alfredo Alcala", "Tom Ziuko"]
        );
        assert_eq!(all("characters"), ["John Constantine", "Chas Chandler"]);
        assert_eq!(all("team"), ["Justice League Dark"]);
        assert_eq!(all("story_arc"), ["Dangerous Habits"]);
        assert_eq!(all("imprint"), ["Vertigo"]);
        assert_eq!(all("format"), ["TPB"]);
        assert_eq!(all("age_rating"), ["Mature 17+"]);
        assert_eq!(all("language"), ["en"]);
        assert!(signals.iter().all(|s| s.source == SOURCE_COMICINFO));
    }
}
