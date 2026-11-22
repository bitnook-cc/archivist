//! The fixed query set and the evaluation cases.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::Deserialize;

/// 2–3 word queries a TTRPG reader types: rules terms, monsters, spells, items, subsystems.
pub const WORD_QUERIES: &[&str] = &[
    "attack of opportunity",
    "grapple check",
    "sneak attack damage",
    "fireball damage",
    "magic missile",
    "saving throw",
    "armor class",
    "hit points",
    "initiative order",
    "difficulty class",
    "spell slots",
    "concentration check",
    "critical hit",
    "death saves",
    "short rest",
    "long rest",
    "ability score increase",
    "proficiency bonus",
    "cover rules",
    "falling damage",
    "darkvision range",
    "owlbear lair",
    "beholder eye rays",
    "mind flayer",
    "lich phylactery",
    "red dragon breath",
    "gelatinous cube",
    "troll regeneration",
    "vampire spawn",
    "goblin ambush",
    "kobold traps",
    "turn undead",
    "wish spell",
    "lightning bolt",
    "cure wounds",
    "healing potion",
    "bag of holding",
    "vorpal sword",
    "cursed item",
    "magic item rarity",
    "experience points",
    "random encounter table",
    "wandering monsters",
    "secret door",
    "poison damage",
    "frightened condition",
    "stealth check",
    "climbing speed",
    "mounted combat",
    "naval combat",
    "ship weapons",
    "starship combat",
    "sanity loss",
    "character creation",
    "downtime activities",
    "crafting rules",
    "spellcasting focus",
    "wild shape",
    "paladin smite",
    "warlock patron",
    "ice dragon encounter",
    "dragon lair actions",
];

/// Exact phrases (positions on the unstemmed field / FTS5 phrase on the exact table).
pub const PHRASES: &[&str] = &[
    "attack of opportunity",
    "saving throw",
    "armor class",
    "hit points",
    "difficulty class",
    "magic missile",
    "bag of holding",
    "turn undead",
    "spell slot",
    "critical hit",
    "death saving throw",
    "proficiency bonus",
    "long rest",
    "wandering monsters",
    "random encounter",
    "secret door",
    "cold breath",
    "lair actions",
    "ability check",
    "half-elf",
    "the dungeon master decides",
    "at the start of its turn",
];

/// Misspellings and the intended word (for the typo fallback).
pub const TYPOS: &[(&str, &str)] = &[
    ("grappel", "grapple"),
    ("firebal", "fireball"),
    ("owlbaer", "owlbear"),
    ("beholdr", "beholder"),
    ("initative", "initiative"),
    ("perseption", "perception"),
    ("necromacy", "necromancy"),
    ("lycantrope", "lycanthrope"),
    ("paladn", "paladin"),
    ("concentraton", "concentration"),
    ("teleportaion", "teleportation"),
    ("disadvantag", "disadvantage"),
];

#[derive(Debug, Clone)]
pub struct EvalCase {
    pub id: String,
    pub query: String,
    /// (hash, relevant 0-based pages; empty = the whole book is relevant)
    pub relevant: Vec<(Vec<u8>, Vec<i64>)>,
}

#[derive(Deserialize)]
struct EvalFile {
    cases: Vec<RawCase>,
}

#[derive(Deserialize)]
struct RawCase {
    id: String,
    plan_file: Option<String>,
    description: String,
    relevant_sources: Vec<RawSource>,
}

#[derive(Deserialize)]
struct RawSource {
    document_id: i64,
    #[serde(default)]
    pages: Vec<i64>,
}

#[derive(Deserialize)]
struct Plan {
    query: String,
}

/// The gold cases of `retrieval.json`. The query text is the `query` field of the case's
/// plan file (what the user typed), else the case description.
pub fn load_gold(eval: &Path, map: &Connection) -> Result<Vec<EvalCase>> {
    let file: EvalFile = serde_json::from_str(&std::fs::read_to_string(eval)?)?;
    let base = eval.parent().unwrap();
    let mut out = Vec::new();
    for c in file.cases {
        let query = match &c.plan_file {
            Some(p) => {
                let plan: Plan = serde_json::from_str(
                    &std::fs::read_to_string(base.join(p)).with_context(|| p.clone())?,
                )?;
                plan.query
            }
            None => c.description.clone(),
        };
        let mut relevant = Vec::new();
        for s in c.relevant_sources {
            let hash: Vec<u8> = map.query_row(
                "SELECT hash FROM doc_map WHERE doc_id = ?1",
                [s.document_id],
                |r| r.get(0),
            )?;
            // retrieval.json pages are 1-based PDF page numbers, like ttrpg-indexer's pages.
            relevant.push((hash, s.pages.iter().map(|p| p - 1).collect()));
        }
        out.push(EvalCase {
            id: c.id,
            query,
            relevant,
        });
    }
    Ok(out)
}

pub fn load_proxy(map: &Connection) -> Result<Vec<EvalCase>> {
    let mut stmt = map.prepare("SELECT id, query, hash, pages FROM proxy_cases ORDER BY id")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Vec<u8>>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, query, hash, pages) = row?;
        let pages: Vec<i64> = serde_json::from_str(&pages)?;
        out.push(EvalCase {
            id: format!("proxy-{id}"),
            query,
            relevant: vec![(hash, pages.iter().map(|p| p - 1).collect())],
        });
    }
    Ok(out)
}
