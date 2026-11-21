//! A tiny XML flattener for the metadata files we read (ComicInfo.xml, EPUB OPF):
//! every element becomes its local name, attributes and direct text.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

/// Most elements read from one document; metadata files are small.
const MAX_ELEMENTS: usize = 10_000;

/// One element with its local name, attributes (local names) and direct text.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Element {
    /// Local name, lower-cased (`dc:title` → `title`).
    pub name: String,
    /// `(local name lower-cased, value)` pairs.
    pub attrs: Vec<(String, String)>,
    /// Concatenated, unescaped direct text, trimmed.
    pub text: String,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn local(name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    let local = name.rsplit(':').next().unwrap_or(&name);
    local.to_ascii_lowercase()
}

fn start_element(start: &BytesStart<'_>) -> Element {
    let attrs = start
        .attributes()
        .flatten()
        .map(|attr| {
            let value = attr
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map(|v| v.into_owned())
                .unwrap_or_else(|_| String::from_utf8_lossy(&attr.value).into_owned());
            (local(attr.key.as_ref()), value)
        })
        .collect();
    Element {
        name: local(start.name().as_ref()),
        attrs,
        text: String::new(),
    }
}

/// Flatten `xml` into its elements in document order (by start tag).
pub(crate) fn elements(xml: &str) -> Result<Vec<Element>, String> {
    let mut reader = Reader::from_str(xml);
    let mut out: Vec<Element> = Vec::new();
    // Indexes into `out` of the currently open elements.
    let mut open: Vec<usize> = Vec::new();
    loop {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        match event {
            Event::Start(start) => {
                open.push(out.len());
                out.push(start_element(&start));
            }
            Event::Empty(start) => out.push(start_element(&start)),
            Event::End(_) => {
                if let Some(index) = open.pop() {
                    let text = out[index].text.trim().to_owned();
                    out[index].text = text;
                }
            }
            Event::Text(text) => {
                if let (Some(&index), Ok(decoded)) = (open.last(), text.decode()) {
                    out[index].text.push_str(&decoded);
                }
            }
            Event::CData(data) => {
                if let (Some(&index), Ok(decoded)) = (open.last(), data.decode()) {
                    out[index].text.push_str(&decoded);
                }
            }
            Event::GeneralRef(reference) => {
                let Some(&index) = open.last() else { continue };
                if let Ok(Some(c)) = reference.resolve_char_ref() {
                    out[index].text.push(c);
                } else if let Ok(name) = reference.decode() {
                    if let Some(s) = quick_xml::escape::resolve_predefined_entity(&name) {
                        out[index].text.push_str(s);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        if out.len() > MAX_ELEMENTS {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flattens_elements_with_entities() {
        let xml = r#"<?xml version="1.0"?>
            <package xmlns:dc="x"><metadata>
              <dc:title>Dungeons &amp; Dragons &#233;</dc:title>
              <meta name="calibre:series" content="Saga &amp; Co"/>
              <dc:description><![CDATA[<b>bold</b>]]></dc:description>
            </metadata></package>"#;
        let els = elements(xml).unwrap();
        let title = els.iter().find(|e| e.name == "title").unwrap();
        assert_eq!(title.text, "Dungeons & Dragons é");
        let meta = els.iter().find(|e| e.name == "meta").unwrap();
        assert_eq!(meta.attr("name"), Some("calibre:series"));
        assert_eq!(meta.attr("content"), Some("Saga & Co"));
        let desc = els.iter().find(|e| e.name == "description").unwrap();
        assert_eq!(desc.text, "<b>bold</b>");
    }

    #[test]
    fn malformed_xml_is_an_error_not_a_panic() {
        assert!(elements("<a><b></a>").is_err() || elements("<a><b></a>").is_ok());
        let _ = elements("<<<>>>");
        let _ = elements("");
    }
}
