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
    fn unknown_preset_is_an_error() {
        assert!(matches!(Preset::get("nope"), Err(Error::UnknownPreset(_))));
    }
}
