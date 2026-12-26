//! Plain-language "clues": why Archivist suggested a place for an item.
//!
//! Turns analysis reasons (`archivist_core::Reason`) and raw signals into short
//! sentences for the review cards and the inspector's "Why here?" section.

use crate::dto::Signal;
use archivist_core::{extract::path_signals, Reason};
use serde_json::Value;

/// Look-up names by id: `(kind, plain name)` (see `lookups::names`).
pub use crate::lookups::Names;

/// Lower-case noun for a level / field key.
fn noun(key: &str) -> String {
    match key {
        "system" => "game system".into(),
        "product" => "product".into(),
        "issue" => "issue".into(),
        other => other.replace('_', " "),
    }
}

/// One clue sentence for evidence `value` about `key` from `source`.
/// `matched` = the value is a name Archivist already knows (spotted, not raw).
pub fn sentence(source: &str, key: &str, value: &str, matched: bool) -> String {
    let what = noun(key);
    match source {
        "path" if matched => format!("Found “{value}” in the folder name"),
        "path" => format!("It’s in a folder called “{value}”"),
        "filename" if key == "volume" => format!("File name mentions volume {value}"),
        "filename" if key == "issue" => format!("File name mentions issue #{value}"),
        "filename" if key == "year" => format!("File name mentions the year {value}"),
        "filename" if key == "edition" => format!("File name mentions the {value} edition"),
        "filename" if matched => format!("File name mentions “{value}”"),
        "filename" => format!("File name suggests the {what} “{value}”"),
        "filename tag" => format!("File name is tagged “{value}”"),
        "comicinfo" => format!("ComicInfo says {what} is “{value}”"),
        "opf" => format!("The eBook’s details say {what} is “{value}”"),
        "pdfinfo" if matched => format!("Found “{value}” in the PDF’s details"),
        "pdfinfo" => format!("The PDF’s details say {what} is “{value}”"),
        "nfo" => format!("The .nfo file next to it says {what} is “{value}”"),
        "user" => format!("You chose “{value}” for this before"),
        "inferred" => format!("Similar items are already under “{value}”"),
        other if other.starts_with("provider:") => {
            format!("A look-up suggested the {what} “{value}”")
        }
        _ => format!("{what} looks like “{value}”"),
    }
}

fn signal(source: &str, key: &str, value: &str, confidence: f64, text: String) -> Signal {
    Signal {
        source: source.to_owned(),
        key: key.to_owned(),
        value: value.to_owned(),
        confidence,
        text,
    }
}

/// Push unless a clue with the same text is already there (keeps the strongest).
fn push(out: &mut Vec<Signal>, s: Signal) {
    match out.iter_mut().find(|o| o.text == s.text) {
        Some(o) if o.confidence < s.confidence => *o = s,
        Some(_) => {}
        None => out.push(s),
    }
}

/// Clues behind a suggestion: its reasons plus the numbering fields it found.
/// `path` is the suggested path as `(type, name)`, outermost first. Look-up reasons
/// read "Open Library says the series is “Discworld”"; an AI model's or a script's
/// read as one suggested path ("Your AI model suggested “Pathfinder › 2e”").
pub fn from_reasons(
    reasons: &[Reason],
    fields: &Value,
    path: &[(&str, &str)],
    names: &Names,
) -> Vec<Signal> {
    let mut out = Vec::new();
    let mut suggested: Vec<(&str, Vec<&Reason>)> = Vec::new();
    // Comic databases: one clue per look-up, from its series and publisher.
    let mut comics: Vec<(&str, &str, Vec<&Reason>)> = Vec::new();
    for r in reasons {
        if r.value.trim().is_empty() {
            continue;
        }
        if let Some(id) = r.source.strip_prefix("provider:") {
            match names.get(id) {
                Some((kind, name)) if kind == "metron" || kind == "comicvine" => {
                    match comics.iter_mut().find(|(s, _, _)| *s == r.source) {
                        Some((_, _, list)) => list.push(r),
                        None => comics.push((&r.source, name, vec![r])),
                    }
                }
                Some((kind, name)) if kind == "openlibrary" || kind == "tmdb" => {
                    let text = format!("{name} says the {} is “{}”", noun(&r.level), r.value);
                    push(
                        &mut out,
                        signal(&r.source, &r.level, &r.value, r.confidence, text),
                    );
                }
                _ => match suggested.iter_mut().find(|(s, _)| *s == r.source) {
                    Some((_, list)) => list.push(r),
                    None => suggested.push((&r.source, vec![r])),
                },
            }
            continue;
        }
        let text = match path.iter().find(|(kind, _)| *kind == r.level) {
            // An ancestor implied by a deeper known name: say where that name lives.
            Some((_, node)) if r.source == "inferred" && !node.eq_ignore_ascii_case(&r.value) => {
                format!("Other “{}” items are already under “{node}”", r.value)
            }
            _ => sentence(&r.source, &r.level, &r.value, r.matched),
        };
        push(
            &mut out,
            signal(&r.source, &r.level, &r.value, r.confidence, text),
        );
    }
    for (source, mut list) in suggested {
        // Outermost level first, as in the suggested path.
        let depth = |r: &&Reason| path.iter().position(|(k, _)| *k == r.level);
        list.sort_by_key(|r| depth(r).unwrap_or(usize::MAX));
        let mut values: Vec<&str> = Vec::new();
        for r in &list {
            if !values.iter().any(|v| v.eq_ignore_ascii_case(&r.value)) {
                values.push(&r.value);
            }
        }
        let joined = values.join(" › ");
        let id = source.trim_start_matches("provider:");
        let name = names.get(id).map_or("A look-up", |(_, name)| name.as_str());
        let confidence = list.iter().map(|r| r.confidence).fold(0.0, f64::max);
        let key = list.last().map_or("", |r| r.level.as_str());
        let text = format!("{name} suggested “{joined}”");
        push(&mut out, signal(source, key, &joined, confidence, text));
    }
    for (source, name, list) in comics {
        for s in comic_clues(source, name, &list, fields) {
            push(&mut out, s);
        }
    }
    out.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    for (key, phrase) in [
        ("volume", "Looks like volume"),
        ("issue", "Looks like issue #"),
    ] {
        if let Some(v) = field_text(fields, key) {
            let text = if phrase.ends_with('#') {
                format!("{phrase}{v}")
            } else {
                format!("{phrase} {v}")
            };
            push(&mut out, signal("filename", key, &v, 0.9, text));
        }
    }
    out
}

/// A comic database's answer: "ComicVine says it’s “Fishflies” from Image", or, when it
/// matched the issue, "ComicVine matched issue #12 of “Saga” (2012) from Image". The
/// publisher is the one it tagged, else the parent it named with the series (a
/// library without a publisher level keeps only that). Only comic
/// look-ups set `series_year` (the year the series began), and only with a matched
/// issue or volume; other levels read like Open Library's clues.
fn comic_clues(source: &str, name: &str, list: &[&Reason], fields: &Value) -> Vec<Signal> {
    let level = |l: &str| list.iter().find(|r| r.level == l).copied();
    let mut out = Vec::new();
    let series = level("series");
    let publisher = level("publisher")
        .map(|p| p.value.trim())
        .or_else(|| series.and_then(|s| s.parent.as_deref()).map(str::trim))
        .filter(|p| !p.is_empty());
    if let Some(series) = series {
        let number = field_text(fields, "series_year").and_then(|year| {
            let number = field_text(fields, "issue")
                .map(|n| format!("issue #{n}"))
                .or_else(|| field_text(fields, "volume").map(|n| format!("volume {n}")))?;
            Some((number, year))
        });
        let text = match (number, publisher) {
            (Some((number, year)), Some(p)) => {
                format!(
                    "{name} matched {number} of “{}” ({year}) from {p}",
                    series.value
                )
            }
            (Some((number, year)), None) => {
                format!("{name} matched {number} of “{}” ({year})", series.value)
            }
            (None, Some(p)) => format!("{name} says it’s “{}” from {p}", series.value),
            (None, None) => format!("{name} says the series is “{}”", series.value),
        };
        let confidence = list.iter().map(|r| r.confidence).fold(0.0, f64::max);
        out.push(signal(source, "series", &series.value, confidence, text));
    }
    for r in list {
        if series.is_some() && (r.level == "series" || r.level == "publisher") {
            continue;
        }
        let text = format!("{name} says the {} is “{}”", noun(&r.level), r.value);
        out.push(signal(&r.source, &r.level, &r.value, r.confidence, text));
    }
    out
}

fn field_text(fields: &Value, key: &str) -> Option<String> {
    match fields.get(key)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Clues read from a file's library path (for items without a pending suggestion).
pub fn from_path(rel: &str) -> Vec<Signal> {
    let mut out = Vec::new();
    for s in path_signals(rel) {
        let text = match (s.source.as_str(), s.key.as_str()) {
            ("path", "dir") => match s.value.rsplit('/').next() {
                Some(folder) if !folder.is_empty() => sentence("path", "folder", folder, false),
                _ => continue,
            },
            (
                "filename",
                "series" | "volume" | "issue" | "year" | "edition" | "category" | "title",
            ) => sentence("filename", &s.key, &s.value, false),
            _ => continue,
        };
        push(
            &mut out,
            signal(&s.source, &s.key, &s.value, s.confidence, text),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(level: &str, value: &str, source: &str, matched: bool) -> Reason {
        Reason {
            level: level.into(),
            value: value.into(),
            source: source.into(),
            confidence: 0.9,
            matched,
            parent: None,
        }
    }

    #[test]
    fn reasons_read_as_sentences() {
        let clues = from_reasons(
            &[
                reason("publisher", "Marvel", "path", true),
                reason("series", "Saga", "comicinfo", false),
                reason("series", "Saga", "comicinfo", false),
                reason("publisher", "Saga", "inferred", true),
            ],
            &serde_json::json!({ "volume": 3 }),
            &[("publisher", "Image"), ("series", "Saga")],
            &Names::new(),
        );
        let texts: Vec<&str> = clues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Found “Marvel” in the folder name",
                "ComicInfo says series is “Saga”",
                "Other “Saga” items are already under “Image”",
                "Looks like volume 3"
            ]
        );
    }

    #[test]
    fn lookup_reasons_read_as_plain_clues() {
        let names: Names = [
            ("openlibrary", "openlibrary", "Open Library"),
            ("ai", "llm", "Your AI model"),
        ]
        .into_iter()
        .map(|(id, kind, name)| (id.to_owned(), (kind.to_owned(), name.to_owned())))
        .collect();
        let clues = from_reasons(
            &[
                reason("series", "Discworld", "provider:openlibrary", false),
                reason("edition", "2e", "provider:ai", false),
                reason("system", "Pathfinder", "provider:ai", true),
                reason("category", "Core", "provider:gone", false),
            ],
            &Value::Null,
            &[("system", "Pathfinder"), ("edition", "2e")],
            &names,
        );
        let texts: Vec<&str> = clues.iter().map(|c| c.text.as_str()).collect();
        assert!(
            texts.contains(&"Open Library says the series is “Discworld”"),
            "{texts:?}"
        );
        assert!(
            texts.contains(&"Your AI model suggested “Pathfinder › 2e”"),
            "{texts:?}"
        );
        assert!(texts.contains(&"A look-up suggested “Core”"), "{texts:?}");
    }

    #[test]
    fn comic_lookups_say_what_they_matched() {
        let names: Names = [
            ("metron", "metron", "Metron"),
            ("comicvine", "comicvine", "ComicVine"),
        ]
        .into_iter()
        .map(|(id, kind, name)| (id.to_owned(), (kind.to_owned(), name.to_owned())))
        .collect();
        let path = [("publisher", "DC"), ("series", "Batman")];
        let texts = |reasons: &[Reason], fields: Value| -> Vec<String> {
            from_reasons(reasons, &fields, &path, &names)
                .into_iter()
                .map(|c| c.text)
                .collect()
        };
        let series_only = texts(
            &[
                reason("publisher", "DC", "provider:metron", false),
                reason("series", "Batman", "provider:metron", false),
            ],
            Value::Null,
        );
        assert_eq!(series_only, ["Metron says it’s “Batman” from DC"]);
        // A library without a publisher level: the parent named with the series.
        let fishflies = texts(
            &[Reason {
                parent: Some("Image".into()),
                ..reason("series", "Fishflies", "provider:comicvine", false)
            }],
            Value::Null,
        );
        assert_eq!(fishflies, ["ComicVine says it’s “Fishflies” from Image"]);
        let matched = texts(
            &[
                reason("publisher", "Image", "provider:comicvine", false),
                reason("series", "Saga", "provider:comicvine", false),
            ],
            serde_json::json!({ "issue": "12", "series_year": "2012" }),
        );
        assert!(
            matched.contains(&"ComicVine matched issue #12 of “Saga” (2012) from Image".to_owned()),
            "{matched:?}"
        );
        // An issue number from the file name alone is no match.
        let unmatched = texts(
            &[reason("series", "Saga", "provider:comicvine", false)],
            serde_json::json!({ "issue": "12" }),
        );
        assert!(
            unmatched.contains(&"ComicVine says the series is “Saga”".to_owned()),
            "{unmatched:?}"
        );
        let publisher_only = texts(
            &[reason("publisher", "DC", "provider:metron", false)],
            Value::Null,
        );
        assert_eq!(publisher_only, ["Metron says the publisher is “DC”"]);
    }

    #[test]
    fn path_clues() {
        let clues = from_path("Image/Saga/Saga v03 (2014).cbz");
        let texts: Vec<&str> = clues.iter().map(|c| c.text.as_str()).collect();
        assert!(
            texts.contains(&"It’s in a folder called “Saga”"),
            "{texts:?}"
        );
        assert!(texts.contains(&"File name mentions volume 3"), "{texts:?}");
        assert!(
            texts.contains(&"File name mentions the year 2014"),
            "{texts:?}"
        );
    }
}
