//! Path templates and the file-name sanitizer (design §5, "Templates").
//!
//! Syntax: `{field}`, `{field:02}` (zero-pad numbers), `{field?}` (optional),
//! `{field:02?}`, `{ - field?}` (punctuation and spaces before the name are written
//! only when the field has a value), `{{`/`}}` for literal braces; `/` separates folders. `{file}` and
//! `{original_path}` may expand to several folders. An empty optional field drops
//! itself, the literal characters attached to it (`v` in ` v{volume?}`, the brackets in
//! `({year?})`) and one adjacent run of separators; a folder that renders empty
//! disappears.
//!
//! Every rendered folder or file name passes through [`sanitize_component`], the union
//! of the Windows and macOS rules.

use crate::{Error, Result};
use unicode_normalization::UnicodeNormalization;

/// Fields whose values are paths (`/` keeps separating folders).
pub const PATH_FIELDS: &[&str] = &["file", "original_path"];

/// Longest file or folder name written, in UTF-8 bytes.
pub const MAX_COMPONENT_BYTES: usize = 200;

/// Longest extension kept intact when a name is truncated.
const MAX_EXTENSION_BYTES: usize = 16;

/// Characters that separate words in names; an empty optional field takes one
/// adjacent run of them along.
fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '–' | '—' | ',' | '.' | ';')
}

/// A field reference inside a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    /// Zero-pad numbers to this many digits (`{volume:02}`).
    pub pad: Option<usize>,
    /// `{field?}`: may be empty.
    pub optional: bool,
    /// Literal text written before the value only when the field has one (` - ` in
    /// `{ - subtitle?}`). An empty field with a prefix drops nothing else.
    pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Field(Field),
}

/// A parsed path template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// Folder segments (split on `/`), each a sequence of pieces.
    segments: Vec<Vec<Piece>>,
}

/// A rendered piece of one segment.
enum Part {
    Text(String),
    /// A non-empty field value; `path` values keep their `/`.
    Value {
        text: String,
        path: bool,
    },
    /// An optional field that rendered empty.
    Empty,
    /// An empty optional field with its own prefix: it vanishes without touching the
    /// text around it.
    Nothing,
}

impl Template {
    /// Parse a template; errors name the problem.
    pub fn parse(text: &str) -> Result<Template> {
        let bad = |why: &str| Error::InvalidTemplate(format!("{text}: {why}"));
        let mut segments = Vec::new();
        let mut pieces: Vec<Piece> = Vec::new();
        let mut literal = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    literal.push('{');
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    literal.push('}');
                }
                '}' => return Err(bad("unmatched '}'")),
                '{' => {
                    let mut spec = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some('{' | '/') | None => return Err(bad("unclosed '{'")),
                            Some(c) => spec.push(c),
                        }
                    }
                    let (spec, optional) = match spec.strip_suffix('?') {
                        Some(rest) => (rest, true),
                        None => (spec.as_str(), false),
                    };
                    let (name, pad) = match spec.split_once(':') {
                        Some((name, pad)) => {
                            let width = pad
                                .parse::<usize>()
                                .ok()
                                .filter(|w| *w <= 12)
                                .ok_or_else(|| bad(&format!("bad padding '{pad}'")))?;
                            (name, Some(width))
                        }
                        None => (spec, None),
                    };
                    // Literal text before the name: `{ - subtitle?}`.
                    let name = name.trim_end();
                    let name_start = name
                        .char_indices()
                        .rev()
                        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '-')
                        .last()
                        .map_or(name.len(), |(i, _)| i);
                    let (prefix, name) = name.split_at(name_start);
                    // A dash right before the name belongs to the prefix (`{-subtitle?}`).
                    let dashes = name.len() - name.trim_start_matches('-').len();
                    let (prefix, name) = (format!("{prefix}{}", &name[..dashes]), &name[dashes..]);
                    // Only punctuation and spaces: `{a b}` stays a bad field name.
                    if prefix.chars().any(char::is_alphanumeric) {
                        return Err(bad(&format!("bad field name '{}'", spec.trim())));
                    }
                    if name.is_empty()
                        || !name
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                    {
                        return Err(bad(&format!("bad field name '{name}'")));
                    }
                    if !literal.is_empty() {
                        pieces.push(Piece::Text(std::mem::take(&mut literal)));
                    }
                    pieces.push(Piece::Field(Field {
                        name: name.to_owned(),
                        pad,
                        optional,
                        // Blank space alone is not a prefix (`{ volume }` = `{volume}`).
                        prefix: if prefix.trim().is_empty() {
                            String::new()
                        } else {
                            prefix
                        },
                    }));
                }
                '/' | '\\' => {
                    if !literal.is_empty() {
                        pieces.push(Piece::Text(std::mem::take(&mut literal)));
                    }
                    if !pieces.is_empty() {
                        segments.push(std::mem::take(&mut pieces));
                    }
                }
                c => literal.push(c),
            }
        }
        if !literal.is_empty() {
            pieces.push(Piece::Text(literal));
        }
        if !pieces.is_empty() {
            segments.push(pieces);
        }
        if segments.is_empty() {
            return Err(bad("empty template"));
        }
        Ok(Template { segments })
    }

    /// All fields, in order of appearance.
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.segments.iter().flatten().filter_map(|p| match p {
            Piece::Field(f) => Some(f),
            Piece::Text(_) => None,
        })
    }

    /// The fields of the last segment (the file name), in order.
    pub fn file_fields(&self) -> impl Iterator<Item = &str> {
        self.segments
            .last()
            .into_iter()
            .flatten()
            .filter_map(|p| match p {
                Piece::Field(f) => Some(f.name.as_str()),
                Piece::Text(_) => None,
            })
    }

    /// The field the folder right above the file name consists of, when it is that
    /// one field alone (`product` in `{category}/{product}/{file}`).
    pub fn parent_field(&self) -> Option<&str> {
        let n = self.segments.len();
        match self.segments.get(n.checked_sub(2)?)?.as_slice() {
            [Piece::Field(f)] => Some(f.name.as_str()),
            _ => None,
        }
    }

    /// The leading folders that are plain text (`_Unsorted` in
    /// `_Unsorted/{original_path}`), joined with `/`.
    pub fn literal_prefix(&self) -> String {
        let mut out = Vec::new();
        for segment in &self.segments {
            match segment.as_slice() {
                [Piece::Text(text)] => out.push(sanitize_component(text)),
                _ => break,
            }
        }
        out.join("/")
    }

    /// Render with `value` supplying field values (`None` or blank = empty). Returns the
    /// relative `/`-separated path with every component sanitized, or the names of the
    /// required fields that were empty.
    pub fn render(
        &self,
        value: &dyn Fn(&str) -> Option<String>,
    ) -> std::result::Result<String, Vec<String>> {
        let mut missing = Vec::new();
        let mut components: Vec<String> = Vec::new();
        for segment in &self.segments {
            let mut parts: Vec<Part> = segment
                .iter()
                .map(|piece| match piece {
                    Piece::Text(text) => Part::Text(text.clone()),
                    Piece::Field(field) => {
                        let text = value(&field.name)
                            .map(|v| v.trim().to_owned())
                            .filter(|v| !v.is_empty())
                            .map(|v| pad(&v, field.pad));
                        match text {
                            Some(text) => Part::Value {
                                text: format!("{}{text}", field.prefix),
                                path: PATH_FIELDS.contains(&field.name.as_str()),
                            },
                            None if field.optional && !field.prefix.is_empty() => Part::Nothing,
                            None if field.optional => Part::Empty,
                            None => {
                                missing.push(field.name.clone());
                                Part::Empty
                            }
                        }
                    }
                })
                .collect();
            drop_empty_fields(&mut parts);
            // Concatenate, splitting path values into folders.
            let mut current = String::new();
            let mut pieces_of_segment: Vec<String> = Vec::new();
            for part in parts {
                match part {
                    Part::Text(text) => current.push_str(&text),
                    Part::Value { text, path: false } => current.push_str(&text),
                    Part::Value { text, path: true } => {
                        let mut split = text.split(['/', '\\']).peekable();
                        while let Some(piece) = split.next() {
                            current.push_str(piece);
                            if split.peek().is_some() {
                                pieces_of_segment.push(std::mem::take(&mut current));
                            }
                        }
                    }
                    Part::Empty | Part::Nothing => {}
                }
            }
            pieces_of_segment.push(current);
            for piece in pieces_of_segment {
                if !piece.trim().is_empty() {
                    components.push(sanitize_component(&piece));
                }
            }
        }
        if !missing.is_empty() {
            return Err(missing);
        }
        Ok(components.join("/"))
    }
}

/// Remove empty optional fields with their attached characters and one separator run.
fn drop_empty_fields(parts: &mut [Part]) {
    for k in 0..parts.len() {
        if !matches!(parts[k], Part::Empty) {
            continue;
        }
        // Characters glued to the field ("v" in " v{volume?}", "(" and ")").
        if let Some(Part::Text(prev)) = k.checked_sub(1).and_then(|i| parts.get_mut(i)) {
            let keep = prev.trim_end_matches(|c: char| !is_separator(c)).len();
            prev.truncate(keep);
        }
        if let Some(Part::Text(next)) = parts.get_mut(k + 1) {
            *next = next
                .trim_start_matches(|c: char| !is_separator(c))
                .to_owned();
        }
        // One run of separators: the one before, else the one after when nothing
        // precedes in this folder name.
        let mut removed_left = false;
        if let Some(Part::Text(prev)) = k.checked_sub(1).and_then(|i| parts.get_mut(i)) {
            let keep = prev.trim_end_matches(is_separator).len();
            if keep < prev.len() {
                prev.truncate(keep);
                removed_left = true;
            }
        }
        let nothing_before = parts[..k].iter().all(|p| match p {
            Part::Text(t) => t.trim().is_empty(),
            Part::Value { .. } => false,
            Part::Empty | Part::Nothing => true,
        });
        if !removed_left && nothing_before {
            if let Some(Part::Text(next)) = parts.get_mut(k + 1) {
                *next = next.trim_start_matches(is_separator).to_owned();
            }
        }
    }
}

/// Zero-pad the integer part of a number (`3` → `03`, `1.5` → `01.5`); other text is
/// returned unchanged.
fn pad(value: &str, width: Option<usize>) -> String {
    let Some(width) = width else {
        return value.to_owned();
    };
    let (int, frac) = match value.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (value, None),
    };
    let numeric = !int.is_empty()
        && int.chars().all(|c| c.is_ascii_digit())
        && frac.is_none_or(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_digit()));
    if !numeric {
        return value.to_owned();
    }
    let mut out = format!("{int:0>width$}");
    if let Some(frac) = frac {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Device names Windows reserves, with or without an extension.
fn is_reserved(base: &str) -> bool {
    let upper = base.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let chars: Vec<char> = upper.chars().collect();
    let [a, b, c, digit] = chars.as_slice() else {
        return false;
    };
    matches!((a, b, c), ('C', 'O', 'M') | ('L', 'P', 'T'))
        && matches!(digit, '0'..='9' | '¹' | '²' | '³')
}

/// Zero-width and bidirectional formatting characters: invisible, and able to make a
/// name display differently from what it is (review O9).
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{061C}'
            | '\u{FEFF}'
    )
}

/// Make one file or folder name valid on both Windows and macOS: NFC; no control
/// characters, no zero-width or bidi formatting characters; `:` → ` -`; `<>"/\|?*` → `_`; whitespace runs collapsed; no leading dots
/// (hidden files) or spaces; no trailing dots or spaces; Windows device names get a `_`;
/// at most [`MAX_COMPONENT_BYTES`] bytes, keeping the extension. Never empty.
pub fn sanitize_component(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.nfc() {
        match c {
            c if c.is_control() || is_invisible(c) => {}
            ':' => out.push_str(" -"),
            '<' | '>' | '"' | '/' | '\\' | '|' | '?' | '*' => out.push('_'),
            c if c.is_whitespace() => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
    }
    let mut out = out
        .trim_start_matches([' ', '.'])
        .trim_end_matches([' ', '.'])
        .replace("  ", " ");
    if out.is_empty() {
        out.push('_');
    }
    let stem = &out[..out.find('.').unwrap_or(out.len())];
    let base = stem.trim_end();
    if is_reserved(base) {
        out.insert(base.len(), '_');
    }
    truncate_name(&out, MAX_COMPONENT_BYTES)
}

/// Cut `name` to at most `max` bytes on a char boundary, keeping a short extension.
fn truncate_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_owned();
    }
    let ext = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= MAX_EXTENSION_BYTES => &name[i..],
        _ => "",
    };
    let budget = max - ext.len();
    let stem = &name[..name.len() - ext.len()];
    let mut end = budget.min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = stem[..end].trim_end_matches([' ', '.']);
    let stem = if stem.is_empty() { "_" } else { stem };
    format!("{stem}{ext}")
}

/// Key under which two paths are the same file on a case-insensitive,
/// normalization-insensitive filesystem (the defaults on Windows and macOS).
pub fn path_key(path: &str) -> String {
    path.nfc().flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// `(template, values, expected)`.
    type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str);

    fn render(template: &str, values: &[(&str, &str)]) -> std::result::Result<String, Vec<String>> {
        let map: HashMap<&str, &str> = values.iter().copied().collect();
        Template::parse(template)
            .unwrap()
            .render(&|name| map.get(name).map(|v| (*v).to_owned()))
    }

    #[test]
    fn renders_fields_and_padding() {
        let cases: &[Case] = &[
            (
                "{publisher}/{series}/{series} v{volume:02}.{ext}",
                &[
                    ("publisher", "Image"),
                    ("series", "Saga"),
                    ("volume", "3"),
                    ("ext", "cbz"),
                ],
                "Image/Saga/Saga v03.cbz",
            ),
            ("{n:03}", &[("n", "1.5")], "001.5"),
            ("{n:02}", &[("n", "123")], "123"),
            ("{n:02}", &[("n", "IV")], "IV"),
            ("a{{b}}/{x}", &[("x", "y")], "a{b}/y"),
            (
                "{p}/{file}",
                &[("p", "P"), ("file", "Maps/Big Map.png")],
                "P/Maps/Big Map.png",
            ),
            (
                "_Unsorted/{original_path}",
                &[("original_path", "a/b.pdf")],
                "_Unsorted/a/b.pdf",
            ),
            // Values never add folders unless they are paths.
            (
                "{publisher}/{x}",
                &[("publisher", "AC/DC"), ("x", "y")],
                "AC_DC/y",
            ),
        ];
        for (template, values, expected) in cases {
            assert_eq!(
                render(template, values).as_deref(),
                Ok(*expected),
                "{template}"
            );
        }
    }

    #[test]
    fn prefixed_optional_fields() {
        let comics = "{publisher}/{series}/{series} v{volume:02}{ #issue:03?}{ - subtitle?}.{ext}";
        let base = [
            ("publisher", "Image"),
            ("series", "Locke & Key"),
            ("volume", "2"),
            ("ext", "epub"),
        ];
        assert_eq!(
            render(comics, &base).as_deref(),
            Ok("Image/Locke & Key/Locke & Key v02.epub")
        );
        let mut with = base.to_vec();
        with.push(("subtitle", "Head Games"));
        assert_eq!(
            render(comics, &with).as_deref(),
            Ok("Image/Locke & Key/Locke & Key v02 - Head Games.epub")
        );
        with.push(("issue", "7"));
        assert_eq!(
            render(comics, &with).as_deref(),
            Ok("Image/Locke & Key/Locke & Key v02 #007 - Head Games.epub")
        );
        // A prefix may be glued to the name; blank space alone is no prefix.
        assert_eq!(render("a{-x?}b", &[("x", "1")]).as_deref(), Ok("a-1b"));
        assert_eq!(render("a{-x?}b", &[]).as_deref(), Ok("ab"));
        assert_eq!(render("{ x }", &[("x", "1")]).as_deref(), Ok("1"));
        // A required field with a prefix is still required.
        assert_eq!(render("{ - x}", &[]), Err(vec!["x".to_owned()]));
        assert_eq!(render("{ - x}", &[("x", "1")]).as_deref(), Ok("- 1"));
        let t = Template::parse("{ - subtitle?}").unwrap();
        let field = t.fields().next().unwrap();
        assert_eq!(
            (field.name.as_str(), field.prefix.as_str()),
            ("subtitle", " - ")
        );
    }

    #[test]
    fn optional_fields_drop_cleanly() {
        let cases: &[Case] = &[
            (
                "{system}/{edition?}/{category}",
                &[("system", "D&D"), ("category", "Core")],
                "D&D/Core",
            ),
            (
                "{series_index?} - {title}.{ext}",
                &[("title", "Dune"), ("ext", "epub")],
                "Dune.epub",
            ),
            (
                "{series_index?} - {title}.{ext}",
                &[("series_index", "2"), ("title", "Dune"), ("ext", "epub")],
                "2 - Dune.epub",
            ),
            (
                "{title} - {sub?}.{ext}",
                &[("title", "T"), ("ext", "pdf")],
                "T.pdf",
            ),
            (
                "{title} - {sub?} - {year}",
                &[("title", "T"), ("year", "2020")],
                "T - 2020",
            ),
            (
                "{series} v{volume:02?}.{ext}",
                &[("series", "Saga"), ("ext", "cbz")],
                "Saga.cbz",
            ),
            (
                "{title} ({year?}).{ext}",
                &[("title", "T"), ("ext", "cbz")],
                "T.cbz",
            ),
            (
                "{title} ({year?}).{ext}",
                &[("title", "T"), ("year", "1999"), ("ext", "cbz")],
                "T (1999).cbz",
            ),
            (
                "{series} v{volume:02?} ({year?}).{ext}",
                &[("series", "S"), ("ext", "cbz")],
                "S.cbz",
            ),
            ("{a}{b?} - {c}", &[("a", "A"), ("c", "C")], "A - C"),
            (
                "{author}/{series?}/{title}.{ext}",
                &[("author", "X"), ("title", "Y"), ("ext", "pdf")],
                "X/Y.pdf",
            ),
            ("{a?}/{b}", &[("b", "B")], "B"),
        ];
        for (template, values, expected) in cases {
            assert_eq!(
                render(template, values).as_deref(),
                Ok(*expected),
                "{template}"
            );
        }
    }

    #[test]
    fn missing_required_fields_are_reported() {
        assert_eq!(
            render("{publisher}/{series}/{x?}", &[("series", "S")]),
            Err(vec!["publisher".to_owned()])
        );
        assert_eq!(render("{a}", &[("a", "  ")]), Err(vec!["a".to_owned()]));
    }

    #[test]
    fn bad_templates_are_errors() {
        for bad in ["{a", "a}", "{}", "{a:x}", "{a b}", "", "/"] {
            assert!(Template::parse(bad).is_err(), "{bad}");
        }
        let t = Template::parse("_Unsorted/Old/{original_path}").unwrap();
        assert_eq!(t.literal_prefix(), "_Unsorted/Old");
        assert_eq!(t.fields().count(), 1);
    }

    #[test]
    fn sanitizer_table() {
        let cases: &[(&str, &str)] = &[
            ("Batman: Year One", "Batman - Year One"),
            ("What?", "What_"),
            ("a<b>c\"d|e*f", "a_b_c_d_e_f"),
            ("back\\slash", "back_slash"),
            ("tab\there\u{7}", "tabhere"),
            ("trailing. . ", "trailing"),
            ("  lead", "lead"),
            (".hidden", "hidden"),
            ("...", "_"),
            ("", "_"),
            ("many    spaces", "many spaces"),
            ("CON", "CON_"),
            ("con.txt", "con_.txt"),
            ("Nul.tar.gz", "Nul_.tar.gz"),
            ("COM1", "COM1_"),
            ("lpt9.pdf", "lpt9_.pdf"),
            ("COM10", "COM10"),
            ("CONSOLE", "CONSOLE"),
            ("AUX .pdf", "AUX_ .pdf"),
            ("Cafe\u{301}", "Café"),
            // Review O9: COM0/LPT0 are reserved too; invisible formatting is dropped.
            ("COM0", "COM0_"),
            ("lpt0.pdf", "lpt0_.pdf"),
            ("Saga\u{202E}fdp.exe", "Sagafdp.exe"),
            ("zero\u{200B}width\u{FEFF}", "zerowidth"),
            ("\u{2066}iso\u{2069}", "iso"),
        ];
        for (input, expected) in cases {
            assert_eq!(sanitize_component(input), *expected, "{input:?}");
        }
    }

    #[test]
    fn long_names_keep_their_extension() {
        let long = format!("{}.pdf", "é".repeat(150));
        let out = sanitize_component(&long);
        assert!(out.len() <= MAX_COMPONENT_BYTES);
        assert!(out.ends_with(".pdf"));
        assert!(out.starts_with('é'));
        let no_ext = "x".repeat(300);
        assert_eq!(sanitize_component(&no_ext).len(), MAX_COMPONENT_BYTES);
        let long_ext = format!("a.{}", "b".repeat(250));
        assert_eq!(sanitize_component(&long_ext).len(), MAX_COMPONENT_BYTES);
    }

    #[test]
    fn path_keys_fold_case_and_normalization() {
        assert_eq!(path_key("A/Cafe\u{301}.PDF"), path_key("a/café.pdf"));
        assert_ne!(path_key("a/b"), path_key("a/c"));
    }
}
