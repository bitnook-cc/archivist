//! Built-in library types. Each preset is a TOML file in `presets/` at the repo root,
//! embedded at compile time and copied into a new library's `library.toml`, so a library
//! never depends on the app version's preset afterwards.

use crate::{library::Schema, Error, Result};
use serde::Deserialize;

const BUILT_IN: &[(&str, &str)] = &[
    ("comics", include_str!("../../../presets/comics.toml")),
    ("ttrpg", include_str!("../../../presets/ttrpg.toml")),
    ("books", include_str!("../../../presets/books.toml")),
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
    fn unknown_preset_is_an_error() {
        assert!(matches!(Preset::get("nope"), Err(Error::UnknownPreset(_))));
    }
}
