//! `.nfo` files beside videos: the details Kodi, Jellyfin, Emby and the *arr programs
//! write (`<movie>`, `<episodedetails>`). A release group's text `.nfo` gives at most
//! the IMDb id it links to.

use super::{xml, Signal, SOURCE_NFO};
use regex::Regex;
use std::{io::Read, path::Path, sync::OnceLock};

/// Largest `.nfo` read; they are a few KB.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Cast members kept (the leads come first).
const MAX_CAST: usize = 12;

pub(super) fn extract(path: &Path) -> Result<Vec<Signal>, String> {
    let mut bytes = Vec::new();
    crate::cloud::open_local(path)
        .and_then(|f| f.take(MAX_BYTES).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(signals(text.trim_start_matches('\u{feff}')))
}

fn imdb_id(text: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(tt\d{6,9})\b").expect("valid regex"))
        .captures(text)
        .map(|c| c[1].to_owned())
}

/// The signals of an `.nfo`'s text.
fn signals(text: &str) -> Vec<Signal> {
    let mut out: Vec<Signal> = Vec::new();
    let mut push = |key: &str, value: &str, confidence: f64| {
        let value = value.trim();
        let known = out.iter().any(|s| s.key == key && s.value == value);
        // Programs write 0 for what they don't know; season 0 is real (specials).
        let unknown = value.is_empty() || (value == "0" && key != "season_number");
        if !unknown && !known {
            out.push(Signal::new(SOURCE_NFO, key, value, confidence));
        }
    };
    // Some programs put a web address after the XML: the elements before it count.
    let end = text.rfind('>').map_or(0, |i| i + 1);
    let elements = xml::elements(&text[..end]).unwrap_or_default();
    let root = elements
        .iter()
        .position(|e| matches!(e.name.as_str(), "movie" | "episodedetails"));
    let Some(root) = root else {
        if let Some(id) = imdb_id(text) {
            push("imdb", &id, 0.9);
        }
        return out;
    };
    let episode = elements[root].name == "episodedetails";
    let mut cast = 0;
    // What a `<name>` belongs to: `<actor><name>`, `<set><name>`.
    let mut owner = "";
    for e in &elements[root + 1..] {
        let text = e.text.trim();
        match e.name.as_str() {
            // A double episode's file has one block per episode: the first one counts.
            "episodedetails" | "movie" => break,
            "actor" => owner = "actor",
            "set" => {
                owner = "set";
                push("collection", text, 0.95);
            }
            "name" if owner == "actor" && cast < MAX_CAST => {
                cast += 1;
                push("cast", text, 0.95);
            }
            "name" if owner == "set" => push("collection", text, 0.95),
            "title" => push("title", text, 0.95),
            "showtitle" => push("show_title", text, 0.95),
            "year" if !episode => push("year", text, 0.95),
            "premiered" | "releasedate" if !episode => {
                push("year", text.get(..4).unwrap_or_default(), 0.9);
            }
            "aired" if episode => {
                push("aired", text, 0.95);
                push("year", text.get(..4).unwrap_or_default(), 0.9);
            }
            "season" if episode => push("season_number", text, 0.95),
            "episode" if episode => push("episode_number", text, 0.95),
            "genre" => {
                for genre in text.split(['/', '|', ',']) {
                    push("genre", genre, 0.95);
                }
            }
            "director" => push("director", text, 0.95),
            "studio" => push(if episode { "network" } else { "studio" }, text, 0.95),
            "mpaa" => push("age_rating", text.trim_start_matches("Rated "), 0.9),
            "runtime" => push("runtime", text, 0.9),
            "uniqueid" => match e.attr("type") {
                Some("imdb") => push("imdb", text, 0.95),
                Some("tmdb") => push("tmdb", text, 0.95),
                _ => {}
            },
            "imdbid" | "imdb_id" => push("imdb", text, 0.95),
            "tmdbid" => push("tmdb", text, 0.95),
            "id" => push("imdb", &imdb_id(text).unwrap_or_default(), 0.95),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(text: &str) -> Vec<(String, String)> {
        signals(text)
            .into_iter()
            .map(|s| (s.key, s.value))
            .collect()
    }

    #[test]
    fn reads_a_movie() {
        let got = pairs(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <movie><title>Alien</title><year>1979</year><genre>Horror</genre><genre>Sci-Fi / Thriller</genre>
            <mpaa>Rated R</mpaa><set><name>Alien Collection</name><overview>x</overview></set>
            <uniqueid type="imdb" default="true">tt0078748</uniqueid><uniqueid type="tmdb">348</uniqueid>
            <director>Ridley Scott</director><studio>20th Century Fox</studio>
            <actor><name>Sigourney Weaver</name><role>Ripley</role></actor></movie>
            https://www.themoviedb.org/movie/348"#,
        );
        let want = [
            ("title", "Alien"),
            ("year", "1979"),
            ("genre", "Horror"),
            ("genre", "Sci-Fi"),
            ("genre", "Thriller"),
            ("age_rating", "R"),
            ("collection", "Alien Collection"),
            ("imdb", "tt0078748"),
            ("tmdb", "348"),
            ("director", "Ridley Scott"),
            ("studio", "20th Century Fox"),
            ("cast", "Sigourney Weaver"),
        ];
        assert_eq!(got, want.map(|(k, v)| (k.to_owned(), v.to_owned())));
    }

    #[test]
    fn reads_the_first_of_a_double_episode() {
        let got = pairs(
            "<episodedetails><title>One</title><showtitle>Firefly</showtitle><season>0</season>\
             <episode>1</episode><aired>2002-12-20</aired></episodedetails>\
             <episodedetails><title>Two</title><episode>2</episode></episodedetails>",
        );
        let want = [
            ("title", "One"),
            ("show_title", "Firefly"),
            ("season_number", "0"),
            ("episode_number", "1"),
            ("aired", "2002-12-20"),
            ("year", "2002"),
        ];
        assert_eq!(got, want.map(|(k, v)| (k.to_owned(), v.to_owned())));
    }

    #[test]
    fn other_text_gives_an_imdb_id_or_nothing() {
        assert_eq!(
            pairs("-= GRP presents =-\nhttps://www.imdb.com/title/tt1375666/"),
            [("imdb".to_owned(), "tt1375666".to_owned())]
        );
        assert!(pairs("hello").is_empty());
        assert!(pairs("").is_empty());
        assert!(pairs("<movie><title>").is_empty());
    }
}
