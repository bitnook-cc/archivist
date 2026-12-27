//! Whether two titles name the same movie or show (the TMDB look-up): equal, or only
//! spelled differently. Never a guess: every word has to be accounted for.

use crate::ontology::normalize::normalize_name;

/// Stands for masked letters (`F**k`, `F_ck`); a letter, so normalizing keeps it.
const MASK: char = '\u{298}';
/// Fewest letters and digits a title compared loosely has.
const MIN_LETTERS: usize = 4;

/// The same but for capitals, punctuation, accents and a leading "The".
pub(crate) fn same(a: &str, b: &str) -> bool {
    let a = normalize_name(a);
    !a.is_empty() && a == normalize_name(b)
}

/// [`same`], or spelled differently: other word breaks (`Dragonball`, `Dragon Ball`),
/// umlauts written out (`Muetter`, `Mütter`) or masked letters (`F_ck`, `F**k`).
pub(crate) fn alike(a: &str, b: &str) -> bool {
    if same(a, b) {
        return true;
    }
    let joined = |text: &str| -> String {
        normalize_name(text)
            .replace(' ', "")
            .replace('ß', "ss")
            .replace("ae", "a")
            .replace("oe", "o")
            .replace("ue", "u")
    };
    let (x, y) = (joined(a), joined(b));
    if x == y && x.chars().count() >= MIN_LETTERS {
        return true;
    }
    let (a, b) = (masked(a), masked(b));
    let letters = |t: &[char]| {
        t.iter()
            .filter(|c| c.is_alphanumeric() && **c != MASK)
            .count()
    };
    (a.contains(&MASK) || b.contains(&MASK))
        && letters(&a) >= MIN_LETTERS
        && letters(&b) >= MIN_LETTERS
        && fits(&a, &b)
}

/// The normalized title with each run of `*` or `_` that follows a letter as [`MASK`].
fn masked(title: &str) -> Vec<char> {
    let mut out = String::with_capacity(title.len());
    let mut last = ' ';
    for c in title.chars() {
        if matches!(c, '*' | '_') && (last.is_alphabetic() || last == MASK) {
            if last != MASK {
                out.push(MASK);
                last = MASK;
            }
        } else {
            out.push(c);
            last = c;
        }
    }
    normalize_name(&out).chars().collect()
}

/// Whether two masked titles can be the same: a mask stands for one or more letters of
/// its word.
fn fits(a: &[char], b: &[char]) -> bool {
    // reach[j]: the first i of `a` and the first j of `b` fit; `inside`: the pair before
    // it was taken by a mask that may go on.
    let (rows, cols) = (a.len() + 1, b.len() + 1);
    let mut reach = vec![false; rows * cols];
    let mut by_a = vec![false; rows * cols];
    let mut by_b = vec![false; rows * cols];
    reach[0] = true;
    for i in 0..rows {
        for j in 0..cols {
            let at = i * cols + j;
            if i > 0 && j > 0 {
                let (x, y) = (a[i - 1], b[j - 1]);
                let before = reach[(i - 1) * cols + j - 1];
                if before && x == y {
                    reach[at] = true;
                }
                by_a[at] |= before && x == MASK && y.is_alphabetic();
                by_b[at] |= before && y == MASK && x.is_alphabetic();
            }
            // The mask goes on over one more letter.
            if j > 0 && by_a[at - 1] && b[j - 1].is_alphabetic() {
                by_a[at] = true;
            }
            if i > 0 && by_b[at - cols] && a[i - 1].is_alphabetic() {
                by_b[at] = true;
            }
            reach[at] |= by_a[at] || by_b[at];
        }
    }
    reach[rows * cols - 1]
}

/// `The Returned (Les Revenants)`, `Lodoss-tou Senki - Record of Lodoss War`: the two
/// names of one title.
pub(crate) fn both_names(title: &str) -> Option<(&str, &str)> {
    let (first, second) = match title.strip_suffix(')').and_then(|t| t.rsplit_once(" (")) {
        Some(parts) => parts,
        None => title.split_once(" - ")?,
    };
    let (first, second) = (first.trim(), second.trim());
    let word = |t: &str| t.chars().any(char::is_alphabetic);
    (word(first) && word(second)).then_some((first, second))
}

/// `The Office (UK)`, `Lego Masters AU`: the show's name and its country (ISO 3166).
pub(crate) fn with_country(title: &str) -> Option<(&str, &'static str)> {
    let (name, code) = title.trim().rsplit_once(' ')?;
    let code = match code.trim_matches(['(', ')']) {
        "US" | "USA" => "US",
        "UK" | "GB" => "GB",
        "AU" => "AU",
        "NZ" => "NZ",
        "CA" => "CA",
        "IE" => "IE",
        _ => return None,
    };
    (!name.trim().is_empty()).then_some((name.trim(), code))
}

/// The words of a title that count when a series name may be among them.
fn words(title: &str) -> Vec<String> {
    normalize_name(title)
        .split(' ')
        .filter(|w| !w.is_empty() && !matches!(*w, "the" | "and"))
        .map(str::to_owned)
        .collect()
}

fn is_number(word: &str) -> bool {
    word.chars().all(|c| c.is_ascii_digit())
}

/// Whether `wanted` may be `title` with the name of its series, going by the words
/// alone: worth asking for the series ([`with_series`]).
pub(crate) fn may_have_series(wanted: &str, title: &str) -> bool {
    let (wanted, title) = (words(wanted), words(title));
    !title.is_empty() && title.len() <= wanted.len() && title.iter().all(|w| wanted.contains(w))
}

/// Whether `wanted` is `title` with the name of its series (TMDB's `collection`) and
/// perhaps a number: `James Bond 007 Goldeneye`, `Resident Evil 2 - Apocalypse`.
/// Without these, the same words have to be left.
pub(crate) fn with_series(wanted: &str, title: &str, collection: &str) -> bool {
    let mut series = words(collection);
    if let Some("collection" | "trilogy" | "saga" | "series") = series.last().map(String::as_str) {
        series.pop();
    }
    let (mut wanted, title) = (words(wanted), words(title));
    let has = |words: &[String], part: &[&str]| part.iter().all(|p| words.iter().any(|w| w == p));
    if series == ["james", "bond"] && !has(&wanted, &["james", "bond"]) && has(&wanted, &["007"]) {
        wanted.extend(series.clone());
    }
    if series.is_empty() || !series.iter().all(|w| wanted.contains(w)) {
        return false;
    }
    // A number the title has must be the one asked for.
    if title.iter().any(|w| is_number(w) && !wanted.contains(w)) {
        return false;
    }
    let rest = |words: &[String]| -> String {
        words
            .iter()
            .filter(|w| !series.contains(w) && !is_number(w))
            .map(String::as_str)
            .collect()
    };
    let (wanted, title) = (rest(&wanted), rest(&title));
    title.chars().count() >= MIN_LETTERS && wanted == title
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_series_name_may_come_before_the_title() {
        let bond = "James Bond Collection";
        for (wanted, title, collection) in [
            ("James Bond GoldenEye", "GoldenEye", bond),
            ("James Bond 007 Dr. No", "Dr. No", bond),
            (
                "007 James Bond - From Russia With Love",
                "From Russia with Love",
                bond,
            ),
            ("007 Goldfinger", "Goldfinger", bond),
            (
                "Resident Evil 2 - Apocalypse",
                "Resident Evil: Apocalypse",
                "Resident Evil Collection",
            ),
        ] {
            assert!(with_series(wanted, title, collection), "{wanted}");
            assert!(may_have_series(wanted, title), "{wanted}");
        }
        for (wanted, title, collection) in [
            ("James Bond GoldenEye", "GoldenEye", "Goldeneye Collection"),
            ("James Bond GoldenEye", "Goldfinger", bond),
            ("James Bond GoldenEye Making Of", "GoldenEye", bond),
            ("James Bond Collection", "GoldenEye", bond),
            ("Iron Man 2", "Iron Man", "Iron Man Collection"),
            ("Iron Man", "Iron Man 2", "Iron Man Collection"),
            ("Warhammer Angels of Death", "Angels of Death", ""),
        ] {
            assert!(!with_series(wanted, title, collection), "{wanted}");
        }
    }

    #[test]
    fn spellings_of_one_title_are_alike() {
        for (a, b) in [
            ("Kevin Can F_ck Himself", "Kevin Can F**K Himself"),
            ("Kevin Can Fuck Himself", "Kevin Can F**K Himself"),
            ("Kevin Can F_ck Himself", "Kevin Can Fuck Himself"),
            ("Kevin Can F***", "Kevin Can Fuck"),
            ("Dragonball", "Dragon Ball"),
            ("Cosmos A Space Time Odyssey", "Cosmos: A Spacetime Odyssey"),
            (
                "Unsere Muetter, unsere Vaeter",
                "Unsere Mütter, unsere Väter",
            ),
            ("MASH", "M*A*S*H"),
        ] {
            assert!(alike(a, b) && alike(b, a), "{a} / {b}");
        }
        for (a, b) in [
            ("Kevin Can F_ck Himself", "Kevin Can Wait"),
            ("Kevin Can F_ck Himself", "Kevin Can Free Himself Now"),
            ("Kevin Can F**k Himself", "Kevin Can Himself"),
            ("Sh*t", "Shrek and Fat"),
            ("Dragonball", "Dragonball GT"),
            ("Alien", "Aliens"),
            ("Angels of Death", "Warhammer 40K Angels of Death"),
            ("Season 1", "Season 11"),
            ("***", "Dark"),
            ("U*", "Up"),
        ] {
            assert!(!alike(a, b) && !alike(b, a), "{a} / {b}");
        }
    }

    #[test]
    fn second_names_and_countries() {
        assert_eq!(
            both_names("The Returned (Les Revenants)"),
            Some(("The Returned", "Les Revenants"))
        );
        assert_eq!(
            both_names("Lodoss-tou Senki - Record of Lodoss War"),
            Some(("Lodoss-tou Senki", "Record of Lodoss War"))
        );
        assert_eq!(both_names("Dark"), None);
        assert_eq!(both_names("Apollo - 13"), None);
        assert_eq!(with_country("The Office (UK)"), Some(("The Office", "GB")));
        assert_eq!(
            with_country("Lego Masters AU"),
            Some(("Lego Masters", "AU"))
        );
        assert_eq!(with_country("This Is Us"), None);
        assert_eq!(with_country("US"), None);
    }
}
