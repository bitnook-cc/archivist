//! Built-in library types. Each preset is a TOML file in `presets/` at the repo root,
//! embedded at compile time and copied into a new library's `library.toml`, so a library
//! never depends on the app version's preset afterwards.

use crate::{library::Schema, Error, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

const BUILT_IN: &[(&str, &str)] = &[
    ("comics", include_str!("../../../presets/comics.toml")),
    ("ttrpg", include_str!("../../../presets/ttrpg.toml")),
    ("books", include_str!("../../../presets/books.toml")),
    ("movies", include_str!("../../../presets/movies.toml")),
    ("tv", include_str!("../../../presets/tv.toml")),
    ("custom", include_str!("../../../presets/custom.toml")),
];

#[derive(Debug, Clone, Deserialize)]
pub struct Preset {
    pub id: String,
    pub label: String,
    pub description: String,
    pub schema: Schema,
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Name patterns a new library's scan skips (`[scan] ignore`): the art and details of
    /// a whole TV show, which belong to no episode.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Known vocabulary per node type (`system`, `publisher`, `category`, …), used to
    /// recognize names during analysis. Seed entries never appear in the ontology until
    /// an item is actually suggested under them (see `analyze`).
    #[serde(default)]
    pub seed: BTreeMap<String, Vec<SeedNode>>,
    /// `[providers]` written into a new library's `library.toml` (look-ups listed for
    /// it, e.g. Metron and ComicVine for comics). Listing is never permission: each
    /// still needs this computer's approval (and its login or key) before it runs.
    #[serde(default)]
    pub providers: Option<toml::Table>,
    /// Tag groups ("facets", design §4.2) of this library type, in display order. Added
    /// to a library's catalog once (`tags::seed_facets`); the user may rename or remove
    /// them afterwards. Known spellings of their values are `seed.<facet id>` entries.
    #[serde(default)]
    pub facets: Vec<FacetDef>,
    /// The kinds of item a library of this type holds ("Adventure", "Map"), copied into a
    /// new library's `[types] list`; known spellings are `seed.type` entries. Every item
    /// has at most one, a tag of the closed [`crate::tags::TYPE`] group.
    #[serde(default)]
    pub types: Vec<String>,
}

/// A tag group a preset defines.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FacetDef {
    /// Node type id (`genre`, `story_arc`).
    pub id: String,
    /// What the app shows as the group's heading ("Story arc").
    pub label: String,
}

/// A known name with its aliases and known children by node type. Top-level seed
/// entries of a non-top level type (e.g. `category`) are templates that may appear
/// under any parent.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct SeedNode {
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Child entries by node type, e.g. `edition = [{ name = "5e" }]` under a system.
    #[serde(flatten)]
    pub children: BTreeMap<String, Vec<SeedNode>>,
}

impl Preset {
    /// All built-in presets, in display order.
    pub fn all() -> Vec<Preset> {
        BUILT_IN
            .iter()
            .map(|(id, src)| parse(id, src).expect("built-in preset is valid"))
            .collect()
    }

    pub fn get(id: &str) -> Result<Preset> {
        BUILT_IN
            .iter()
            .find(|(preset_id, _)| *preset_id == id)
            .map(|(id, src)| parse(id, src))
            .ok_or_else(|| Error::UnknownPreset(id.to_owned()))?
    }
}

/// What a folder seems to hold, by its files' names only.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderGuess {
    /// The preset that fits (`tv`); `None` when the folder doesn't say.
    pub kind: Option<&'static str>,
    /// What there is most of: `videos`, `comics`, `ebooks`, `pdfs`, `images`, `audio`.
    pub mostly: Option<&'static str>,
    /// How many of those, of how many files of these kinds.
    pub count: u64,
    pub files: u64,
}

/// Files looked at by [`guess_folder`], and how long it may take: a network folder must
/// not hold up the dialog.
const GUESS_FILES: u64 = 20_000;
const GUESS_TIME: std::time::Duration = std::time::Duration::from_secs(2);

/// Look at the names in `root` and guess which library type fits. Nothing is opened.
pub fn guess_folder(root: &std::path::Path) -> FolderGuess {
    use crate::video;
    let started = std::time::Instant::now();
    let kinds = ["videos", "comics", "ebooks", "pdfs", "images", "audio"];
    let mut counts = [0u64; 6];
    let (mut episodes, mut seen) = (0u64, 0u64);
    // Breadth first, so a huge first subfolder doesn't decide alone.
    let mut dirs = std::collections::VecDeque::from([(root.to_owned(), String::new())]);
    'walk: while let Some((dir, rel)) = dirs.pop_front() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if seen >= GUESS_FILES || started.elapsed() > GUESS_TIME {
                break 'walk;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with(['.', '$']) {
                continue;
            }
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push_back((entry.path(), path));
                continue;
            }
            seen += 1;
            let ext = name
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .unwrap_or_default();
            let class = match ext.as_str() {
                _ if video::is_video(&name) => 0,
                "cbz" | "cbr" | "cb7" => 1,
                "epub" | "mobi" | "azw3" => 2,
                "pdf" => 3,
                "jpg" | "jpeg" | "png" | "gif" | "webp" => 4,
                "mp3" | "wav" | "ogg" | "flac" | "m4a" => 5,
                _ => continue,
            };
            counts[class] += 1;
            if class == 0
                && video::episode(&path)
                    .is_some_and(|e| !e.guessed && !matches!(e.number, video::Number::Extra))
            {
                episodes += 1;
            }
        }
    }
    // Pictures lie beside everything (posters, covers): they count only alone.
    if counts[..4].iter().any(|n| *n > 0) {
        counts[4] = 0;
        counts[5] = 0;
    }
    let files: u64 = counts.iter().sum();
    let Some((class, &count)) = counts.iter().enumerate().max_by_key(|(_, n)| **n) else {
        return FolderGuess::default();
    };
    if count * 2 <= files {
        return FolderGuess {
            files,
            ..FolderGuess::default()
        };
    }
    FolderGuess {
        kind: match class {
            0 if episodes * 2 > count => Some("tv"),
            0 => Some("movies"),
            1 => Some("comics"),
            2 => Some("books"),
            // PDFs are rulebooks, novels or comics.
            _ => None,
        },
        mostly: Some(kinds[class]),
        count,
        files,
    }
}

fn parse(id: &str, src: &str) -> Result<Preset> {
    let preset: Preset = toml::from_str(src)?;
    debug_assert_eq!(preset.id, id, "preset file id matches its registry key");
    Ok(preset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_built_in_presets_parse() {
        let presets = Preset::all();
        assert_eq!(presets.len(), BUILT_IN.len());
        for preset in presets {
            assert!(
                !preset.schema.template.is_empty(),
                "{} has a template",
                preset.id
            );
        }
    }

    #[test]
    fn ttrpg_levels() {
        let ttrpg = Preset::get("ttrpg").unwrap();
        assert_eq!(
            ttrpg.schema.levels,
            ["system", "edition", "category", "product"]
        );
    }

    #[test]
    fn presets_define_tag_groups() {
        let ids = |preset: &str| -> Vec<String> {
            Preset::get(preset)
                .unwrap()
                .facets
                .into_iter()
                .map(|f| f.id)
                .collect()
        };
        assert_eq!(
            ids("comics"),
            [
                "genre",
                "universe",
                "imprint",
                "writer",
                "artist",
                "story_arc",
                "characters",
                "format",
                "age_rating",
                "language",
                "publisher"
            ]
        );
        assert_eq!(
            ids("ttrpg"),
            [
                "game_system",
                "game_edition",
                "genre",
                "topics",
                "designer",
                "level_range",
                "edition_era"
            ]
        );
        assert_eq!(ids("books"), ["genre", "author", "language", "subjects"]);
        assert_eq!(ids("custom"), ["genre"]);
        assert_eq!(
            ids("movies"),
            [
                "genre",
                "director",
                "cast",
                "collection",
                "studio",
                "quality",
                "age_rating",
                "language"
            ]
        );
        assert_eq!(
            ids("tv"),
            [
                "genre",
                "cast",
                "network",
                "quality",
                "age_rating",
                "language"
            ]
        );
        let ttrpg = Preset::get("ttrpg").unwrap();
        assert!(ttrpg.types.iter().any(|t| t == "Map"));
        assert!(ttrpg.seed["type"]
            .iter()
            .all(|t| ttrpg.types.contains(&t.name)));
        let comics = Preset::get("comics").unwrap();
        let sf = comics.seed["genre"]
            .iter()
            .find(|g| g.name == "Science Fiction")
            .unwrap();
        assert!(sf.aliases.iter().any(|a| a == "Sci-Fi"));
        assert!(comics.seed["format"].iter().any(|f| f.name == "TPB"));
    }

    #[test]
    fn video_presets_take_every_video_and_subtitle() {
        use crate::video::{Shelf, SUBTITLE_EXTENSIONS, VIDEO_EXTENSIONS};
        for (id, shelf) in [("movies", Shelf::Movies), ("tv", Shelf::Shows)] {
            let preset = Preset::get(id).unwrap();
            assert_eq!(Shelf::of_schema(&preset.schema), Some(shelf));
            for ext in VIDEO_EXTENSIONS.iter().chain(SUBTITLE_EXTENSIONS) {
                assert!(preset.extensions.iter().any(|e| e == ext), "{id}: {ext}");
            }
        }
        for id in ["comics", "ttrpg", "books", "custom"] {
            assert_eq!(Shelf::of_schema(&Preset::get(id).unwrap().schema), None);
        }
    }

    #[test]
    fn guesses_what_a_folder_holds() {
        let guess = |files: &[&str]| {
            let dir = tempfile::tempdir().unwrap();
            for f in files {
                let path = dir.path().join(f);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"").unwrap();
            }
            let g = guess_folder(dir.path());
            (g.kind, g.mostly)
        };
        assert_eq!(
            guess(&[
                "Heat (1995)/Heat.mkv",
                "Heat (1995)/poster.jpg",
                "Alien (1979).mp4"
            ]),
            (Some("movies"), Some("videos"))
        );
        assert_eq!(
            guess(&[
                "The Wire/Season 1/The Wire S01E01.mkv",
                "The Wire/Season 1/s01e02.mkv"
            ]),
            (Some("tv"), Some("videos"))
        );
        assert_eq!(
            guess(&["Saga/Saga 01.cbz"]),
            (Some("comics"), Some("comics"))
        );
        assert_eq!(guess(&["Dune.epub"]), (Some("books"), Some("ebooks")));
        assert_eq!(guess(&["Rules.pdf"]), (None, Some("pdfs")));
        assert_eq!(guess(&["a.pdf", "b.cbz"]), (None, None));
        assert_eq!(guess(&[]), (None, None));
    }

    #[test]
    fn unknown_preset_is_an_error() {
        assert!(matches!(Preset::get("nope"), Err(Error::UnknownPreset(_))));
    }
}
