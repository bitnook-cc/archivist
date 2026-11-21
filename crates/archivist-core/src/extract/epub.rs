//! EPUB package metadata (the OPF file named by `META-INF/container.xml`).

use super::{xml, zip_entry_text, Signal, SOURCE_OPF};
use std::path::Path;

/// Signals from the OPF of the EPUB at `path`.
pub(crate) fn extract(path: &Path) -> Result<Vec<Signal>, String> {
    let container = zip_entry_text(path, |name| {
        name.eq_ignore_ascii_case("META-INF/container.xml")
    })?;
    let opf_path = container.and_then(|text| {
        xml::elements(&text)
            .ok()?
            .into_iter()
            .find(|e| e.name == "rootfile")
            .and_then(|e| e.attr("full-path").map(str::to_owned))
    });
    let opf = match opf_path {
        Some(opf_path) => zip_entry_text(path, |name| name == opf_path)?,
        None => None,
    };
    let opf = match opf {
        Some(opf) => Some(opf),
        None => zip_entry_text(path, |name| name.to_ascii_lowercase().ends_with(".opf"))?,
    };
    Ok(opf.map(|text| parse(&text)).unwrap_or_default())
}

pub(crate) fn parse(text: &str) -> Vec<Signal> {
    let Ok(elements) = xml::elements(text) else {
        return Vec::new();
    };
    let mut signals = Vec::new();
    let mut push = |key: &str, value: &str, confidence: f64| {
        let value = value.trim();
        if !value.is_empty() && !signals.iter().any(|s: &Signal| s.key == key) {
            signals.push(Signal::new(SOURCE_OPF, key, value, confidence));
        }
    };
    let mut collection_ids: Vec<(String, String)> = Vec::new();
    for e in &elements {
        match e.name.as_str() {
            "title" => push("title", &e.text, 0.9),
            "creator" => push("author", &e.text, 0.9),
            "publisher" => push("publisher", &e.text, 0.85),
            "date" => {
                if let Some(year) = e
                    .text
                    .get(..4)
                    .filter(|y| y.chars().all(|c| c.is_ascii_digit()))
                {
                    push("year", year, 0.8);
                }
            }
            "identifier" => {
                let scheme = e.attr("scheme").unwrap_or_default().to_ascii_lowercase();
                let digits: String = e
                    .text
                    .chars()
                    .filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x')
                    .collect();
                let isbn_like =
                    (digits.len() == 13 && digits.starts_with("97")) || digits.len() == 10;
                let named = scheme == "isbn" || e.text.to_ascii_lowercase().contains("isbn");
                if (named || isbn_like) && (digits.len() == 10 || digits.len() == 13) {
                    push("isbn", &digits, 0.95);
                }
            }
            "meta" => {
                let name = e.attr("name").unwrap_or_default();
                let content = e.attr("content").unwrap_or_default();
                match name {
                    "calibre:series" => push("series", content, 0.9),
                    "calibre:series_index" => push("series_index", content, 0.9),
                    _ => {}
                }
                match e.attr("property").unwrap_or_default() {
                    "belongs-to-collection" => {
                        if let Some(id) = e.attr("id") {
                            collection_ids.push((format!("#{id}"), e.text.clone()));
                        }
                        push("series", &e.text, 0.85);
                    }
                    "group-position" => {
                        let refines = e.attr("refines").unwrap_or_default();
                        if collection_ids.iter().any(|(id, _)| id == refines) {
                            push("series_index", &e.text, 0.85);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    signals
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(signals: &'a [Signal], key: &str) -> Option<&'a str> {
        signals
            .iter()
            .find(|s| s.key == key)
            .map(|s| s.value.as_str())
    }

    #[test]
    fn reads_epub2_calibre_metadata() {
        let signals = parse(
            r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
              <metadata>
                <dc:title>The Fellowship of the Ring</dc:title>
                <dc:creator opf:role="aut">J. R. R. Tolkien</dc:creator>
                <dc:publisher>Allen &amp; Unwin</dc:publisher>
                <dc:date>1954-07-29T00:00:00+00:00</dc:date>
                <dc:identifier opf:scheme="ISBN">978-0-261-10235-4</dc:identifier>
                <meta name="calibre:series" content="The Lord of the Rings"/>
                <meta name="calibre:series_index" content="1.0"/>
              </metadata></package>"#,
        );
        assert_eq!(get(&signals, "title"), Some("The Fellowship of the Ring"));
        assert_eq!(get(&signals, "author"), Some("J. R. R. Tolkien"));
        assert_eq!(get(&signals, "publisher"), Some("Allen & Unwin"));
        assert_eq!(get(&signals, "year"), Some("1954"));
        assert_eq!(get(&signals, "isbn"), Some("9780261102354"));
        assert_eq!(get(&signals, "series"), Some("The Lord of the Rings"));
        assert_eq!(get(&signals, "series_index"), Some("1.0"));
    }

    #[test]
    fn reads_epub3_collections() {
        let signals = parse(
            r##"<package><metadata>
                <meta property="belongs-to-collection" id="c01">Discworld</meta>
                <meta refines="#c01" property="group-position">7</meta>
              </metadata></package>"##,
        );
        assert_eq!(get(&signals, "series"), Some("Discworld"));
        assert_eq!(get(&signals, "series_index"), Some("7"));
    }
}
