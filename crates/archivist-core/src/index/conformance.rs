//! The conformance suite every [`SearchEngine`] must pass (`docs/indexing.md` §10 Q7:
//! "one conformance test suite runs against every engine"). Written against the trait
//! only: the store's `docs` table stands in for the text store (engines key their rows
//! by its id), and units are added, removed and searched through the trait. Run for the
//! FTS5 engine at the bottom; a Tantivy engine would add one line.

use super::{
    engine::{SearchEngine, UnitData, UnitText, UnitsKey},
    fts::Fts5Engine,
    query::parse,
    store::SCHEMA,
};
use crate::ContentHash;
use rusqlite::{params, Connection};

fn hash(n: u8) -> ContentHash {
    ContentHash([n; 32])
}

struct Fixture<'e> {
    conn: Connection,
    engine: &'e dyn SearchEngine,
}

impl<'e> Fixture<'e> {
    fn new(engine: &'e dyn SearchEngine) -> Fixture<'e> {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        engine.create(&conn).unwrap();
        Fixture { conn, engine }
    }

    /// Store generation `gen` of `hash` with these pages, replacing earlier ones, in
    /// one transaction (as the text store does).
    fn put(&self, h: ContentHash, gen: u32, pages: &[&str]) {
        let units: Vec<UnitText<'_>> = pages
            .iter()
            .enumerate()
            .map(|(n, text)| UnitText::plain(n as u32, text))
            .collect();
        self.put_units(h, gen, &units);
    }

    /// [`Fixture::put`] with headings and weights.
    fn put_units(&self, h: ContentHash, gen: u32, units: &[UnitText<'_>]) {
        let tx = self.conn.unchecked_transaction().unwrap();
        self.engine.remove(&tx, &h).unwrap();
        tx.execute("DELETE FROM docs WHERE hash = ?1", [h]).unwrap();
        tx.execute(
            "INSERT INTO docs (hash, gen, kind, text_version, units, chars, written_at)
             VALUES (?1, ?2, 'pdf', 1, ?3, 0, 0)",
            params![h, gen, units.len()],
        )
        .unwrap();
        let key = UnitsKey {
            hash: h,
            gen,
            doc: tx.last_insert_rowid(),
        };
        self.engine.add(&tx, &key, units).unwrap();
        tx.commit().unwrap();
    }

    fn remove(&self, h: ContentHash) {
        let tx = self.conn.unchecked_transaction().unwrap();
        self.engine.remove(&tx, &h).unwrap();
        tx.execute("DELETE FROM docs WHERE hash = ?1", [h]).unwrap();
        tx.commit().unwrap();
    }

    /// `(hash byte, page)` of the hits, best first.
    fn find(&self, q: &str, filter: Option<&[ContentHash]>) -> Vec<(u8, u32)> {
        self.engine
            .search(&self.conn, &parse(q), filter, 100)
            .unwrap()
            .hits
            .iter()
            .map(|h| (h.hash.0[0], h.n))
            .collect()
    }

    fn sorted(&self, q: &str) -> Vec<(u8, u32)> {
        let mut hits = self.find(q, None);
        hits.sort_unstable();
        hits
    }
}

fn corpus(f: &Fixture<'_>) {
    f.put(
        hash(1),
        1,
        &[
            "You can grapple a creature that is no more than one size larger.",
            "The ice dragon lair is cold. Dragons sleep here.",
            "Fire and frost both deal damage.",
        ],
    );
    f.put(
        hash(2),
        1,
        &[
            "Grappling rules for the dragon rider.",
            "A dragon of ice lies in its lair.",
            "Wyrm hoards: gold and frost gems. Élan vital.",
        ],
    );
    f.put(hash(3), 1, &["Naval combat on the open sea."]);
}

/// Every check, against one engine.
fn conformance(engine: &dyn SearchEngine) {
    let f = Fixture::new(engine);
    corpus(&f);

    // All words on the same page (AND), whatever their order.
    assert_eq!(f.sorted("lair ice dragon"), vec![(1, 1), (2, 1)]);
    assert_eq!(f.sorted("naval sea"), vec![(3, 0)]);
    assert!(f.sorted("naval dragon").is_empty());

    // A phrase matches those words in that order only.
    assert_eq!(f.sorted("\"ice dragon\""), vec![(1, 1)]);
    assert_eq!(f.sorted("\"dragon of ice\" lair"), vec![(2, 1)]);
    assert!(f.sorted("\"dragon ice\"").is_empty());

    // Exclusion of words and phrases.
    assert_eq!(f.sorted("dragon lair -cold"), vec![(2, 1)]);
    assert_eq!(f.sorted("dragon lair -\"ice dragon\""), vec![(2, 1)]);

    // OR between alternatives, combined with other words.
    assert_eq!(f.sorted("fire OR wyrm"), vec![(1, 2), (2, 2)]);
    assert_eq!(f.sorted("frost fire OR gold"), vec![(1, 2), (2, 2)]);
    assert_eq!(f.sorted("damage fire OR gold"), vec![(1, 2)]);

    // Stemming: forgiving endings; exact matches rank above stemmed ones.
    assert_eq!(f.sorted("grappling"), vec![(1, 0), (2, 0)]);
    assert_eq!(f.find("grappling", None)[0], (2, 0));
    assert_eq!(f.find("grapple", None)[0], (1, 0));
    assert_eq!(f.sorted("dragons"), vec![(1, 1), (2, 0), (2, 1)]);
    // A quoted word is exact: no stemming.
    assert_eq!(f.sorted("\"grappling\""), vec![(2, 0)]);
    // Diacritics are folded.
    assert_eq!(f.sorted("elan"), vec![(2, 2)]);

    // The hash filter restricts inside the search; an empty filter finds nothing.
    assert_eq!(f.find("dragon", Some(&[hash(2)])).len(), 2);
    assert!(f
        .find("dragon", Some(&[hash(2)]))
        .iter()
        .all(|(h, _)| *h == 2));
    assert!(f.find("dragon", Some(&[])).is_empty());
    assert!(f.find("dragon", Some(&[hash(9)])).is_empty());

    // Typo fallback: only a word that finds nothing is replaced.
    engine.maintain(&f.conn).unwrap();
    let found = engine
        .search(&f.conn, &parse("grappel creature"), None, 10)
        .unwrap();
    assert_eq!(found.corrections.len(), 1, "{:?}", found.corrections);
    assert_eq!(
        (
            found.corrections[0].from.as_str(),
            found.corrections[0].to.as_str()
        ),
        ("grappel", "grapple")
    );
    assert_eq!(found.hits.len(), 1);
    let found = engine.search(&f.conn, &parse("grapple"), None, 10).unwrap();
    assert!(found.corrections.is_empty());
    let found = engine.search(&f.conn, &parse("xqzzy"), None, 10).unwrap();
    assert!(found.corrections.is_empty() && found.hits.is_empty());

    // Removal: nothing of the hash is found any more.
    f.remove(hash(3));
    assert!(f.sorted("naval").is_empty());

    // Replacement by generation: only the new generation's text is found, with its
    // generation, and no page twice.
    f.put(
        hash(1),
        2,
        &["Completely new text about a kraken.", "And a sea serpent."],
    );
    assert!(f.find("\"ice dragon\"", None).is_empty());
    assert!(f.find("grapple", None).iter().all(|(h, _)| *h != 1));
    let found = engine.search(&f.conn, &parse("kraken"), None, 10).unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(
        (found.hits[0].hash, found.hits[0].gen, found.hits[0].n),
        (hash(1), 2, 0)
    );
    assert_eq!(f.sorted("sea"), vec![(1, 1)]);

    // A query with nothing to find (only exclusions, or empty) finds nothing.
    assert!(f.find("-kraken", None).is_empty());
    assert!(f.find("", None).is_empty());

    // Sizes and a rebuild from stored text.
    assert!(engine.size(&f.conn).unwrap() > 0);
    let mut docs = vec![(
        UnitsKey {
            hash: hash(2),
            gen: 1,
            doc: f
                .conn
                .query_row("SELECT id FROM docs WHERE hash = ?1", [hash(2)], |r| {
                    r.get(0)
                })
                .unwrap(),
        },
        vec![
            UnitData {
                n: 0,
                text: "Only the rebuilt text: a basilisk.".to_owned(),
                heading: None,
                weight: 1.0,
            },
            UnitData {
                n: 1,
                text: "A page about eyes.".to_owned(),
                heading: Some("Medusa".to_owned()),
                weight: 1.0,
            },
        ],
    )]
    .into_iter();
    engine.rebuild(&f.conn, &mut || Ok(docs.next())).unwrap();
    assert_eq!(f.sorted("basilisk"), vec![(2, 0)]);
    assert!(f.sorted("kraken").is_empty());
    // Headings survive a rebuild.
    assert_eq!(f.sorted("medusa"), vec![(2, 1)]);
}

/// Headings and weights (indexing §3.1, §6.2), against one engine.
fn headings_and_weights(engine: &dyn SearchEngine) {
    let f = Fixture::new(engine);
    let unit = |n: u32, text: &'static str, heading: Option<&'static str>, weight: f64| UnitText {
        n,
        text,
        heading,
        weight,
    };
    f.put_units(
        hash(1),
        1,
        &[
            // The heading alone makes the page a match ("Combat › Grappling").
            unit(
                0,
                "Roll a contest of strength.",
                Some("Combat › Grappling"),
                1.0,
            ),
            unit(1, "Shoving and grappling both use athletics.", None, 1.0),
            unit(2, "Nothing about it here.", Some("Magic"), 1.0),
        ],
    );
    assert_eq!(f.sorted("grappling"), vec![(1, 0), (1, 1)]);
    // All words on the page: one in the heading, one in the text.
    assert_eq!(f.sorted("grappling strength"), vec![(1, 0)]);
    assert!(f.sorted("magic athletics").is_empty());
    // The same words rank higher in a heading than in the text.
    f.put_units(
        hash(2),
        1,
        &[
            unit(
                0,
                "Some words on wyverns and their nests.",
                Some("Wyverns"),
                1.0,
            ),
            unit(1, "Some words on wyverns and their nests.", None, 1.0),
        ],
    );
    assert_eq!(f.find("wyverns", None)[0], (2, 0));
    // A poor page (weight below 1) ranks below the same text at full weight.
    f.put_units(
        hash(3),
        1,
        &[
            unit(0, "The lich keeps its phylactery hidden.", None, 0.5),
            unit(1, "The lich keeps its phylactery hidden.", None, 1.0),
        ],
    );
    assert_eq!(f.find("phylactery", None), vec![(3, 1), (3, 0)]);
    // Removing a hash also removes its weights; a new generation starts afresh.
    f.put_units(
        hash(3),
        2,
        &[unit(0, "The lich keeps its phylactery hidden.", None, 1.0)],
    );
    assert_eq!(f.find("phylactery", None), vec![(3, 0)]);
}

#[test]
fn fts5_conforms() {
    conformance(&Fts5Engine);
    headings_and_weights(&Fts5Engine);
}
