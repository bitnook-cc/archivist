//! Reading status and where the reader left off (design §9.1, catalog v5).
//!
//! `items.reading` is [`UNMARKED`], [`READING`] or [`READ`]. The reader moves it on
//! by itself only forwards: opening an unmarked item makes it "reading", reaching the
//! end makes it "read", and nothing automatic ever takes "read" back (the user can, in
//! Details: [`Catalog::reading_set`]).

use super::Catalog;
use crate::{journal::unix_now, Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::HashMap;

/// Not started (the default).
pub const UNMARKED: &str = "unmarked";
pub const READING: &str = "reading";
pub const READ: &str = "read";
/// The values `items.reading` may take.
pub const STATUSES: [&str; 3] = [UNMARKED, READING, READ];

/// The derived "Browse by" group of reading statuses (not stored as tags).
pub const STATUS: &str = "status";
pub const STATUS_LABEL: &str = "Status";

/// Where the reader left off in an item.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReadingProgress {
    /// Page index (from 0) as text for comics, images and PDFs; an EPUB CFI.
    pub position: String,
    /// The page shown, when the book has pages.
    pub page: Option<u32>,
    pub pages: Option<u32>,
    /// 0..1, for the progress bar on covers.
    pub fraction: f64,
    /// Unix seconds.
    pub updated: i64,
}

/// A position the reader reports.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadingUpdate {
    pub position: String,
    pub page: Option<u32>,
    pub pages: Option<u32>,
    pub fraction: f64,
    /// The last page (or the end of the book) is showing.
    pub finished: bool,
}

/// Longest position stored (a CFI is short; anything longer is not one).
const MAX_POSITION: usize = 4096;

fn item_id(conn: &Connection, uid: &str) -> Result<i64> {
    conn.prepare_cached(
        "SELECT id FROM items WHERE uid = ?1
         UNION ALL
         SELECT i.id FROM item_redirects r JOIN items i ON i.uid = r.new_uid
         WHERE r.old_uid = ?1
         LIMIT 1",
    )?
    .query_row([uid], |r| r.get(0))
    .optional()?
    .ok_or_else(|| Error::ItemNotFound(uid.to_owned()))
}

fn status_of(conn: &Connection, item: i64) -> Result<String> {
    Ok(conn
        .prepare_cached("SELECT reading FROM items WHERE id = ?1")?
        .query_row([item], |r| r.get(0))?)
}

fn set_status(conn: &Connection, item: i64, status: &str) -> Result<()> {
    conn.prepare_cached("UPDATE items SET reading = ?2 WHERE id = ?1 AND reading <> ?2")?
        .execute(params![item, status])?;
    Ok(())
}

/// The status after an automatic step from `current`: forwards only.
pub fn advance(current: &str, to: &str) -> String {
    let rank = |s: &str| match s {
        READ => 2,
        READING => 1,
        _ => 0,
    };
    if rank(to) > rank(current) {
        to.to_owned()
    } else {
        current.to_owned()
    }
}

impl Catalog {
    /// The reading status of item `uid`.
    pub fn reading_status(&self, uid: &str) -> Result<String> {
        let item = item_id(self.conn(), uid)?;
        status_of(self.conn(), item)
    }

    /// Where the reader left off in item `uid`, if it was read here before.
    pub fn reading_progress(&self, uid: &str) -> Result<Option<ReadingProgress>> {
        let item = item_id(self.conn(), uid)?;
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT position, page, pages, fraction, updated FROM reading_progress
                 WHERE item_id = ?1",
            )?
            .query_row([item], |r| {
                Ok(ReadingProgress {
                    position: r.get(0)?,
                    page: r.get(1)?,
                    pages: r.get(2)?,
                    fraction: r.get(3)?,
                    updated: r.get(4)?,
                })
            })
            .optional()?)
    }

    /// Progress (0..1) of the items among `ids` that were read here.
    pub fn reading_fractions(&self, ids: &[i64]) -> Result<HashMap<i64, f64>> {
        let mut out = HashMap::new();
        let mut stmt = self
            .conn()
            .prepare_cached("SELECT fraction FROM reading_progress WHERE item_id = ?1")?;
        for &id in ids {
            if let Some(f) = stmt.query_row([id], |r| r.get::<_, f64>(0)).optional()? {
                out.insert(id, f);
            }
        }
        Ok(out)
    }

    /// The reader opened item `uid`: an unmarked item is now being read. Returns the
    /// status.
    pub fn reading_opened(&self, uid: &str) -> Result<String> {
        let item = item_id(self.conn(), uid)?;
        let status = advance(&status_of(self.conn(), item)?, READING);
        set_status(self.conn(), item, &status)?;
        Ok(status)
    }

    /// Remember where the reader is in item `uid`; reaching the end marks it read.
    /// Returns the status (never moved back from "read").
    pub fn reading_progress_save(&self, uid: &str, update: &ReadingUpdate) -> Result<String> {
        if update.position.len() > MAX_POSITION || update.position.is_empty() {
            return Err(Error::Conflict("not a reading position".into()));
        }
        let fraction = if update.fraction.is_finite() {
            update.fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fraction = if update.finished { 1.0 } else { fraction };
        let item = item_id(self.conn(), uid)?;
        self.conn()
            .prepare_cached(
                "INSERT INTO reading_progress(item_id, position, page, pages, fraction, updated)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(item_id) DO UPDATE SET position = excluded.position,
                   page = excluded.page, pages = excluded.pages,
                   fraction = excluded.fraction, updated = excluded.updated",
            )?
            .execute(params![
                item,
                update.position,
                update.page,
                update.pages,
                fraction,
                unix_now()
            ])?;
        let to = if update.finished { READ } else { READING };
        let status = advance(&status_of(self.conn(), item)?, to);
        set_status(self.conn(), item, &status)?;
        Ok(status)
    }

    /// The user set the reading status of item `uid` (any of [`STATUSES`]).
    pub fn reading_set(&self, uid: &str, status: &str) -> Result<()> {
        if !STATUSES.contains(&status) {
            return Err(Error::Conflict(format!("unknown reading status {status}")));
        }
        let item = item_id(self.conn(), uid)?;
        set_status(self.conn(), item, status)
    }

    /// Set the reading status of several items at once (unknown uids are passed over).
    /// Returns how many changed.
    pub fn reading_set_many(&self, uids: &[String], status: &str) -> Result<usize> {
        if !STATUSES.contains(&status) {
            return Err(Error::Conflict(format!("unknown reading status {status}")));
        }
        let tx = self.conn().unchecked_transaction()?;
        let mut changed = 0;
        for uid in uids {
            let item = match item_id(&tx, uid) {
                Ok(item) => item,
                Err(Error::ItemNotFound(_)) => continue,
                Err(e) => return Err(e),
            };
            if status_of(&tx, item)? != status {
                set_status(&tx, item, status)?;
                changed += 1;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// A reader preference (e.g. `rtl:<series>`).
    pub fn reading_pref(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .prepare_cached("SELECT value FROM reading_prefs WHERE key = ?1")?
            .query_row([key], |r| r.get(0))
            .optional()?)
    }

    /// Set (or with `None` remove) a reader preference.
    pub fn reading_pref_set(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self.conn().execute(
                "INSERT INTO reading_prefs(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            )?,
            None => self
                .conn()
                .execute("DELETE FROM reading_prefs WHERE key = ?1", [key])?,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        let catalog = Catalog::open_in_memory().unwrap();
        catalog
            .conn()
            .execute_batch("INSERT INTO items(uid, title) VALUES ('a', 'Saga 1'), ('b', 'Saga 2');")
            .unwrap();
        catalog
    }

    fn at(page: u32, pages: u32) -> ReadingUpdate {
        ReadingUpdate {
            position: page.to_string(),
            page: Some(page),
            pages: Some(pages),
            fraction: f64::from(page + 1) / f64::from(pages),
            finished: page + 1 == pages,
        }
    }

    #[test]
    fn opening_and_finishing_move_the_status_forwards_only() {
        let c = catalog();
        assert_eq!(c.reading_status("a").unwrap(), UNMARKED);
        assert_eq!(c.reading_opened("a").unwrap(), READING);
        assert_eq!(c.reading_progress_save("a", &at(4, 10)).unwrap(), READING);
        assert_eq!(c.reading_progress_save("a", &at(9, 10)).unwrap(), READ);
        // Paging back, or opening it again, keeps "read".
        assert_eq!(c.reading_progress_save("a", &at(2, 10)).unwrap(), READ);
        assert_eq!(c.reading_opened("a").unwrap(), READ);
        let p = c.reading_progress("a").unwrap().unwrap();
        assert_eq!(
            (p.position.as_str(), p.page, p.pages),
            ("2", Some(2), Some(10))
        );
        assert!((p.fraction - 0.3).abs() < 1e-9);
        // The user can take it back.
        c.reading_set("a", UNMARKED).unwrap();
        assert_eq!(c.reading_status("a").unwrap(), UNMARKED);
        assert!(c.reading_set("a", "skimmed").is_err());
        // Other items are untouched.
        assert_eq!(c.reading_status("b").unwrap(), UNMARKED);
        assert_eq!(c.reading_progress("b").unwrap(), None);
    }

    #[test]
    fn fractions_are_clamped_and_listed() {
        let c = catalog();
        let mut wild = at(1, 10);
        wild.fraction = 7.0;
        c.reading_progress_save("a", &wild).unwrap();
        let mut nan = at(1, 10);
        nan.fraction = f64::NAN;
        nan.position = "epubcfi(/6/4!/4/2)".into();
        c.reading_progress_save("b", &nan).unwrap();
        let ids: Vec<i64> = c
            .conn()
            .prepare("SELECT id FROM items ORDER BY uid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let f = c.reading_fractions(&ids).unwrap();
        assert_eq!(f[&ids[0]], 1.0);
        assert_eq!(f[&ids[1]], 0.0);
        assert!(c
            .reading_progress_save(
                "a",
                &ReadingUpdate {
                    position: String::new(),
                    ..at(1, 2)
                }
            )
            .is_err());
        assert!(matches!(
            c.reading_opened("nope"),
            Err(Error::ItemNotFound(_))
        ));
    }

    #[test]
    fn prefs_round_trip() {
        let c = catalog();
        assert_eq!(c.reading_pref("rtl:node:1").unwrap(), None);
        c.reading_pref_set("rtl:node:1", Some("1")).unwrap();
        assert_eq!(c.reading_pref("rtl:node:1").unwrap().as_deref(), Some("1"));
        c.reading_pref_set("rtl:node:1", None).unwrap();
        assert_eq!(c.reading_pref("rtl:node:1").unwrap(), None);
    }
}
