//! Review of analysis results (design §6.4): listing suggestions, accepting or
//! rejecting them, user corrections, and joining/splitting items.
//!
//! Item statuses: `inbox` (nothing decided), `proposed` (has a suggestion),
//! `accepted` (placed: its level values are set, not yet filed on disk), `filed` (set
//! by M3). `items.assigned_by` records how an item was placed: `accept`, `user`,
//! `assistant` or [`AUTOMATIC`]. An item's place is its level values (design §4.3).

use crate::{
    analyze::Reason,
    catalog::{self, Catalog},
    extract::{insert_signals, Signal, SOURCE_USER},
    hash::ContentHash,
    ontology::{self, normalize::normalize_name, PathNode, PathOf},
    Error, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// `items.assigned_by` of an item analysis placed by itself, because the match was sure.
pub const AUTOMATIC: &str = "auto";

/// Options of [`Catalog::item_assign_with`] / [`crate::Library::item_assign_path_with`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignOptions {
    /// Extracted values to teach as aliases of the chosen nodes (opt-in, review C6);
    /// pick them from [`teach_candidates`]. Empty: the correction applies to this item
    /// only.
    #[serde(default)]
    pub teach: Vec<String>,
}

/// An extracted value of a suggestion that a correction may teach as an alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TeachCandidate {
    /// Level (node type) the value was found for.
    pub level: String,
    /// The value as found.
    pub value: String,
}

/// Values in `suggestion` that analysis extracted but could not match to known
/// vocabulary, one per level and normalized value. When the user picks a node whose
/// name differs, offer "Always file '<value>' under <node>" (unchecked by default) and
/// pass the checked values as [`AssignOptions::teach`].
pub fn teach_candidates(suggestion: &Suggestion) -> Vec<TeachCandidate> {
    candidates_from(&suggestion.reasons)
}

fn candidates_from(reasons: &[Reason]) -> Vec<TeachCandidate> {
    let mut out: Vec<TeachCandidate> = Vec::new();
    for r in reasons {
        if r.matched || r.source == SOURCE_USER || r.source == "inferred" {
            continue;
        }
        let key = normalize_name(&r.value);
        if key.is_empty()
            || out
                .iter()
                .any(|c| c.level == r.level && normalize_name(&c.value) == key)
        {
            continue;
        }
        out.push(TeachCandidate {
            level: r.level.clone(),
            value: r.value.clone(),
        });
    }
    out
}

/// Largest page [`Catalog::suggestions_list`] returns.
pub const MAX_PAGE: usize = 1000;

/// A pending suggestion for an item.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    pub item_id: i64,
    pub uid: String,
    /// The item's current title.
    pub title: String,
    /// Suggested nodes, outermost first; may stop early when a level is unknown.
    pub path: Vec<PathNode>,
    /// Suggested fields (`title`, `volume`, `issue`, `year`, `product`, …).
    pub fields: Value,
    pub confidence: f64,
    pub reasons: Vec<Reason>,
    /// Unix seconds.
    pub created: i64,
    /// The first required level the suggestion has no value for (`publisher`): it is
    /// incomplete, never confident, and [`Catalog::accept_all`] skips it.
    pub missing: Option<String>,
}

impl Suggestion {
    /// A place for every required level, at or above [`crate::HIGH_CONFIDENCE`]: what
    /// "looks right" and is bulk-acceptable.
    pub fn confident(&self) -> bool {
        self.missing.is_none()
            && !self.path.is_empty()
            && self.confidence >= crate::analyze::HIGH_CONFIDENCE
    }
}

/// Which suggestions to list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SuggestionFilter {
    pub min_confidence: Option<f64>,
    pub max_confidence: Option<f64>,
}

/// Position after the last suggestion of a page (sorted by confidence desc, item id).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestionCursor {
    pub confidence: f64,
    pub item_id: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SuggestionPage {
    pub suggestions: Vec<Suggestion>,
    pub next: Option<SuggestionCursor>,
}

fn item_id(conn: &Connection, uid: &str) -> Result<i64> {
    conn.prepare_cached("SELECT id FROM items WHERE uid = ?1")?
        .query_row([uid], |r| r.get(0))
        .optional()?
        .ok_or_else(|| Error::ItemNotFound(uid.to_owned()))
}

fn parse_object(text: &str) -> Map<String, Value> {
    match serde_json::from_str(text) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Blobs of an item.
fn item_hashes(conn: &Connection, item: i64) -> Result<Vec<ContentHash>> {
    let hashes = conn
        .prepare_cached("SELECT hash FROM blobs WHERE item_id = ?1 ORDER BY preferred DESC, hash")?
        .query_map([item], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(hashes)
}

/// Keep `user` signals for a placeholder item (no content to put them on yet).
fn insert_placeholder_signals(conn: &Connection, item: i64, signals: &[Signal]) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO placeholder_signals(item_id, key, value) VALUES (?1, ?2, ?3)",
    )?;
    for s in signals {
        stmt.execute(params![item, s.key, s.value])?;
    }
    Ok(())
}

/// Place an item: set its level values to `place`, merge fields (and title), mark it
/// accepted. Whether a proposed value was confirmed.
pub(crate) fn place(
    conn: &Connection,
    item: i64,
    place: &[i64],
    fields: &Map<String, Value>,
    assigned_by: &str,
) -> Result<bool> {
    let current: String = conn
        .prepare_cached("SELECT fields FROM items WHERE id = ?1")?
        .query_row([item], |r| r.get(0))?;
    let mut merged = parse_object(&current);
    // The assistant's answer is more than a guess from names: its values (already on
    // the item) stay, unless the user places the item themselves.
    let kept: Vec<(String, Value)> = if assigned_by == "user" {
        Vec::new()
    } else {
        crate::assistant::answered_keys(conn, item)?
            .into_iter()
            .filter_map(|k| merged.get(&k).cloned().map(|v| (k, v)))
            .collect()
    };
    for (key, value) in fields {
        if value.is_null() {
            merged.remove(key);
        } else {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged.extend(kept);
    let title = merged
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    conn.prepare_cached(
        "UPDATE items SET fields = ?2, title = COALESCE(?3, title),
           status = 'accepted', assigned_by = ?4 WHERE id = ?1",
    )?
    .execute(params![
        item,
        Value::Object(merged).to_string(),
        title,
        assigned_by
    ])?;
    // Likewise the assistant's level values.
    let answered: Vec<i64> = if assigned_by == "user" {
        Vec::new()
    } else {
        conn.prepare_cached(
            "SELECT t.node_id FROM item_tags t JOIN nodes n ON n.id = t.node_id
             JOIN node_types ty ON ty.id = n.type_id
             WHERE t.item_id = ?1 AND t.state = 'applied' AND ty.hierarchical AND t.source = ?2",
        )?
        .query_map(params![item, crate::assistant::SOURCE], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?
    };
    ontology::set_item_path(conn, item, place, SOURCE_USER)?;
    ontology::set_item_levels(conn, item, &answered, crate::assistant::SOURCE)?;
    conn.prepare_cached("DELETE FROM suggestions WHERE item_id = ?1")?
        .execute([item])?;
    let confirmed = ontology::confirm_nodes(conn, place)?;
    catalog::refresh_fts(conn, [item])?;
    Ok(confirmed)
}

/// Place item `id` at `path` as a user decision: `user` signals on its content, fields
/// merged, status `accepted`, grouping `user`.
pub(crate) fn assign_user(
    conn: &Connection,
    id: i64,
    path: &[PathNode],
    fields: &Map<String, Value>,
) -> Result<()> {
    // The choice itself, as strong signals on the item's content.
    let signals: Vec<Signal> = path
        .iter()
        .map(|n| Signal::new(SOURCE_USER, &n.type_id, &n.name, 1.0))
        .collect();
    let hashes = item_hashes(conn, id)?;
    for &hash in &hashes {
        conn.execute(
            "DELETE FROM signals WHERE hash = ?1 AND source = 'user' AND key != 'rejected_path'",
            [hash],
        )?;
        insert_signals(conn, hash, &signals)?;
    }
    if hashes.is_empty() {
        // A placeholder item (no content yet): kept until its file is downloaded.
        conn.execute(
            "DELETE FROM placeholder_signals WHERE item_id = ?1 AND key != 'rejected_path'",
            [id],
        )?;
        insert_placeholder_signals(conn, id, &signals)?;
    }
    let nodes: Vec<i64> = path.iter().map(|n| n.id).collect();
    place(conn, id, &nodes, fields, "user")?;
    conn.execute("UPDATE items SET grouping = 'user' WHERE id = ?1", [id])?;
    Ok(())
}

/// Accept the suggestion of one item inside a transaction. `Ok(false)` if the item
/// has no usable suggestion.
/// `by`: `items.assigned_by`. Also: whether a proposed value was confirmed.
pub(crate) fn accept_in(conn: &Connection, item: i64, by: &str) -> Result<(bool, bool)> {
    let fields: Option<String> = conn
        .prepare_cached("SELECT fields FROM suggestions WHERE item_id = ?1")?
        .query_row([item], |r| r.get(0))
        .optional()?;
    let Some(fields) = fields else {
        return Ok((false, false));
    };
    let nodes: Vec<i64> = ontology::suggestion_path(conn, item)?
        .iter()
        .map(|n| n.id)
        .collect();
    if nodes.is_empty() {
        return Ok((false, false));
    }
    let confirmed = place(conn, item, &nodes, &parse_object(&fields), by)?;
    Ok((true, confirmed))
}

/// Remember as a user signal that item `id` does not belong at `path`, so analysis does not
/// suggest it there again.
fn remember_rejection(conn: &Connection, id: i64, path: &[PathNode]) -> Result<()> {
    if path.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = path.iter().map(|n| n.name.as_str()).collect();
    let signal = Signal::new(SOURCE_USER, "rejected_path", &names.join("/"), 1.0);
    let hashes = item_hashes(conn, id)?;
    for &hash in &hashes {
        conn.execute(
            "DELETE FROM signals WHERE hash = ?1 AND source = 'user' AND key = 'rejected_path'",
            [hash],
        )?;
        insert_signals(conn, hash, std::slice::from_ref(&signal))?;
    }
    if hashes.is_empty() {
        conn.execute(
            "DELETE FROM placeholder_signals WHERE item_id = ?1 AND key = 'rejected_path'",
            [id],
        )?;
        insert_placeholder_signals(conn, id, std::slice::from_ref(&signal))?;
    }
    Ok(())
}

/// Join `sources` into `target`: their blobs move over (with `roles`, default
/// `extra`) and the source items are deleted. `main` becomes the preferred blob.
pub(crate) fn join_items(
    conn: &Connection,
    target: i64,
    sources: &[i64],
    roles: &HashMap<ContentHash, &str>,
    main: Option<ContentHash>,
) -> Result<()> {
    for &source in sources {
        if source == target {
            continue;
        }
        for hash in item_hashes(conn, source)? {
            let role = roles.get(&hash).copied().unwrap_or("extra");
            conn.prepare_cached(
                "UPDATE blobs SET item_id = ?2, role = ?3, preferred = 0 WHERE hash = ?1",
            )?
            .execute(params![hash, target, role])?;
        }
        // Online-only files never read (placeholder locations) follow too.
        conn.prepare_cached("UPDATE locations SET item_id = ?2 WHERE item_id = ?1")?
            .execute(params![source, target])?;
        // Tags follow (the user's own ones and tombstones included).
        conn.prepare_cached(
            "INSERT OR IGNORE INTO item_tags(item_id, node_id, source, state, added)
             SELECT ?2, node_id, source, state, added FROM item_tags WHERE item_id = ?1
               AND node_id NOT IN (SELECT n.id FROM nodes n JOIN node_types ty ON ty.id = n.type_id
                                   WHERE ty.hierarchical)",
        )?
        .execute(params![source, target])?;
        // Where the reader left off, unless the target has its own.
        conn.prepare_cached(
            "INSERT OR IGNORE INTO reading_progress(item_id, position, page, pages, fraction, updated)
             SELECT ?2, position, page, pages, fraction, updated FROM reading_progress
             WHERE item_id = ?1",
        )?
        .execute(params![source, target])?;
        conn.prepare_cached("DELETE FROM items_fts WHERE rowid = ?1")?
            .execute([source])?;
        // Remember where the item went (and re-point older redirects to it).
        conn.prepare_cached(
            "INSERT INTO item_redirects(old_uid, new_uid)
             SELECT s.uid, t.uid FROM items s, items t WHERE s.id = ?1 AND t.id = ?2
             ON CONFLICT(old_uid) DO UPDATE SET new_uid = excluded.new_uid",
        )?
        .execute(params![source, target])?;
        conn.prepare_cached(
            "UPDATE item_redirects SET new_uid = (SELECT uid FROM items WHERE id = ?2)
             WHERE new_uid = (SELECT uid FROM items WHERE id = ?1)",
        )?
        .execute(params![source, target])?;
        conn.prepare_cached("DELETE FROM items WHERE id = ?1")?
            .execute([source])?;
    }
    for hash in item_hashes(conn, target)? {
        if let Some(role) = roles.get(&hash) {
            conn.prepare_cached("UPDATE blobs SET role = ?2 WHERE hash = ?1")?
                .execute(params![hash, role])?;
        }
    }
    if let Some(main) = main {
        conn.prepare_cached("UPDATE blobs SET preferred = 0 WHERE item_id = ?1")?
            .execute([target])?;
        conn.prepare_cached(
            "UPDATE blobs SET preferred = 1, role = 'main' WHERE hash = ?1 AND item_id = ?2",
        )?
        .execute(params![main, target])?;
    }
    catalog::refresh_fts(conn, [target])?;
    Ok(())
}

impl Catalog {
    /// Resolve a full item uid or a unique prefix of one (as `ls` shows them).
    pub fn item_resolve_uid(&self, prefix: &str) -> Result<String> {
        let prefix = prefix.trim();
        if prefix.is_empty() {
            return Err(Error::ItemNotFound(prefix.to_owned()));
        }
        let found: Vec<String> = self
            .conn()
            .prepare_cached(
                "SELECT uid FROM items WHERE substr(uid, 1, length(?1)) = ?1 ORDER BY uid LIMIT 2",
            )?
            .query_map([prefix], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        match found.as_slice() {
            [uid] => Ok(uid.clone()),
            [] => self
                .item_redirect(prefix)?
                .ok_or_else(|| Error::ItemNotFound(prefix.to_owned())),
            _ => Err(Error::Conflict(format!(
                "item prefix {prefix} is ambiguous"
            ))),
        }
    }
    /// The item a deleted item was joined into (full uid), if any.
    pub fn item_redirect(&self, uid: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT r.new_uid FROM item_redirects r JOIN items i ON i.uid = r.new_uid
                 WHERE r.old_uid = ?1",
            )?
            .query_row([uid], |r| r.get(0))
            .optional()?)
    }

    /// Pending suggestions, most confident first. Pass the previous page's `next` as
    /// `after` to continue.
    pub fn suggestions_list(
        &self,
        filter: &SuggestionFilter,
        after: Option<&SuggestionCursor>,
        limit: usize,
    ) -> Result<SuggestionPage> {
        let limit = limit.clamp(1, MAX_PAGE);
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT s.item_id, i.uid, i.title, NULL, s.fields, s.confidence, s.reasons, s.created,
               s.missing
             FROM suggestions s JOIN items i ON i.id = s.item_id
             WHERE s.confidence >= ?1 AND s.confidence <= ?2
               AND (?3 IS NULL OR s.confidence < ?3 OR (s.confidence = ?3 AND s.item_id > ?4))
             ORDER BY s.confidence DESC, s.item_id
             LIMIT ?5",
        )?;
        let rows: Vec<(Option<i64>, Suggestion)> = stmt
            .query_map(
                params![
                    filter.min_confidence.unwrap_or(f64::NEG_INFINITY),
                    filter.max_confidence.unwrap_or(f64::INFINITY),
                    after.map(|c| c.confidence),
                    after.map_or(0, |c| c.item_id),
                    i64::try_from(limit + 1).unwrap_or(i64::MAX),
                ],
                |r| {
                    let fields: String = r.get(4)?;
                    let reasons: String = r.get(6)?;
                    Ok((
                        r.get(3)?,
                        Suggestion {
                            item_id: r.get(0)?,
                            uid: r.get(1)?,
                            title: r.get(2)?,
                            path: Vec::new(),
                            fields: Value::Object(parse_object(&fields)),
                            confidence: r.get(5)?,
                            reasons: serde_json::from_str(&reasons).unwrap_or_default(),
                            created: r.get(7)?,
                            missing: r.get(8)?,
                        },
                    ))
                },
            )?
            .collect::<rusqlite::Result<_>>()?;
        let paths = ontology::Paths::new(conn)?;
        let mut suggestions = Vec::with_capacity(rows.len().min(limit));
        for (_, mut suggestion) in rows {
            suggestion.path = paths.get(conn, PathOf::Suggestion, suggestion.item_id)?;
            suggestions.push(suggestion);
        }
        let next = if suggestions.len() > limit {
            suggestions.truncate(limit);
            suggestions.last().map(|s| SuggestionCursor {
                confidence: s.confidence,
                item_id: s.item_id,
            })
        } else {
            None
        };
        Ok(SuggestionPage { suggestions, next })
    }

    /// The pending suggestion of one item.
    pub fn suggestion_get(&self, uid: &str) -> Result<Option<Suggestion>> {
        let id = item_id(self.conn(), uid)?;
        let confidence: Option<f64> = self
            .conn()
            .query_row(
                "SELECT confidence FROM suggestions WHERE item_id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(confidence) = confidence else {
            return Ok(None);
        };
        // The page that starts right before this item holds exactly it.
        let filter = SuggestionFilter {
            min_confidence: Some(confidence),
            max_confidence: Some(confidence),
        };
        let cursor = SuggestionCursor {
            confidence,
            item_id: id - 1,
        };
        let page = self.suggestions_list(&filter, Some(&cursor), 1)?;
        Ok(page.suggestions.into_iter().find(|s| s.item_id == id))
    }

    /// Accept an item's suggestion: set its level values and fields, set status
    /// `accepted` and confirm the proposed values.
    pub fn suggestion_accept(&mut self, uid: &str) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        let id = item_id(&tx, uid)?;
        let (accepted, confirmed) = accept_in(&tx, id, "accept")?;
        if !accepted {
            return Err(Error::Conflict(format!(
                "item {uid} has no suggestion to accept"
            )));
        }
        if confirmed {
            ontology::bump_rev(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Accept every complete suggestion (a place, no [`Suggestion::missing`] level)
    /// with confidence ≥ `min_confidence`.
    /// Returns the number accepted.
    pub fn accept_all(&mut self, min_confidence: f64) -> Result<usize> {
        let tx = self.conn_mut().transaction()?;
        let ids: Vec<i64> = tx
            .prepare(
                "SELECT s.item_id FROM suggestions s
                 WHERE s.confidence >= ?1 AND s.missing IS NULL
                   AND EXISTS (SELECT 1 FROM suggestion_nodes n WHERE n.item_id = s.item_id)
                   -- Only items with a file here or online (review C33).
                   AND (EXISTS (SELECT 1 FROM blobs b JOIN locations l ON l.hash = b.hash
                                WHERE b.item_id = s.item_id AND l.state = 'present')
                        OR EXISTS (SELECT 1 FROM locations l
                                   WHERE l.item_id = s.item_id AND l.state = 'pending'))
                 ORDER BY s.item_id",
            )?
            .query_map([min_confidence], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut count = 0;
        let mut any_confirmed = false;
        for id in ids {
            let (accepted, confirmed) = accept_in(&tx, id, "accept")?;
            count += usize::from(accepted);
            any_confirmed |= confirmed;
        }
        if any_confirmed {
            ontology::bump_rev(&tx)?;
        }
        tx.commit()?;
        Ok(count)
    }

    /// Reject an item's suggestion: it goes back to the inbox, and the rejected path
    /// is remembered as a user signal so re-analysis does not suggest it confidently
    /// again.
    pub fn suggestion_reject(&mut self, uid: &str) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        let id = item_id(&tx, uid)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT item_id FROM suggestions WHERE item_id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(Error::Conflict(format!(
                "item {uid} has no suggestion to reject"
            )));
        }
        let path = ontology::suggestion_path(&tx, id)?;
        remember_rejection(&tx, id, &path)?;
        tx.execute("DELETE FROM suggestions WHERE item_id = ?1", [id])?;
        tx.execute(
            "UPDATE items SET status = 'inbox' WHERE id = ?1 AND status = 'proposed'",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Assign an item by hand (a user correction): place it at `place` (one value per
    /// level, in any order; empty: nowhere) with `fields` and record the choice as
    /// `user` signals. The correction applies to this item only; see
    /// [`Catalog::item_assign_with`] to also teach aliases.
    pub fn item_assign(
        &mut self,
        uid: &str,
        place: &[i64],
        fields: &Map<String, Value>,
    ) -> Result<()> {
        self.item_assign_with(uid, place, fields, &AssignOptions::default())
    }

    /// [`Catalog::item_assign`], and add the extracted values in `options.teach` as
    /// aliases of the chosen nodes at their levels ("always file X under Y"), so
    /// re-analysis of similar items follows the choice. Each value must be one of the
    /// item's [`teach_candidates`] for a level on the chosen path; a name a confirmed
    /// sibling owns is never taken.
    pub fn item_assign_with(
        &mut self,
        uid: &str,
        place: &[i64],
        fields: &Map<String, Value>,
        options: &AssignOptions,
    ) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        assign_with(&tx, uid, place, fields, options)?;
        tx.commit()?;
        Ok(())
    }

    /// Whether analysis placed the item by itself ([`AUTOMATIC`]) and it can still be taken
    /// back ([`Catalog::item_unplace`]).
    pub fn item_matched(&self, uid: &str) -> Result<bool> {
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT status = 'accepted' AND assigned_by IS ?2 FROM items WHERE uid = ?1",
            )?
            .query_row(params![uid, AUTOMATIC], |r| r.get(0))
            .optional()?
            .unwrap_or(false))
    }

    /// Take back a placement that was not organized yet (the "Undo" after placing an
    /// item in review): the item becomes undecided again (`inbox`, no place) and the
    /// `user` signals of the choice are dropped, so the next analysis or
    /// [`crate::Library::refresh_suggestions`] suggests a place for it again. Places
    /// created for it stay. Only `accepted` items can be taken back. A match analysis made
    /// by itself ([`AUTOMATIC`]) was wrong then: it is remembered like a rejected suggestion.
    pub fn item_unplace(&mut self, uid: &str) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        let id = item_id(&tx, uid)?;
        let (status, automatic): (String, bool) = tx.query_row(
            "SELECT status, assigned_by IS ?2 FROM items WHERE id = ?1",
            params![id, AUTOMATIC],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if status != "accepted" {
            return Err(Error::Conflict(format!(
                "item {uid} is not waiting to be organized"
            )));
        }
        if automatic {
            remember_rejection(&tx, id, &ontology::item_path(&tx, id)?)?;
        }
        for hash in item_hashes(&tx, id)? {
            tx.execute(
                "DELETE FROM signals WHERE hash = ?1 AND source = 'user' AND key != 'rejected_path'",
                [hash],
            )?;
        }
        // An online-only item keeps its choice here until its content arrives (C33).
        tx.execute(
            "DELETE FROM placeholder_signals WHERE item_id = ?1 AND key != 'rejected_path'",
            [id],
        )?;
        tx.execute(
            "UPDATE items SET status = 'inbox', assigned_by = NULL WHERE id = ?1",
            [id],
        )?;
        ontology::clear_item_path(&tx, id)?;
        catalog::refresh_fts(&tx, [id])?;
        ontology::bump_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Join items: all files of `others` move into `target` (as `extra` files) and the
    /// other items are deleted. Analysis will not regroup the result.
    pub fn item_join(&mut self, target: &str, others: &[&str]) -> Result<()> {
        let tx = self.conn_mut().transaction()?;
        let target_id = item_id(&tx, target)?;
        let mut sources = Vec::new();
        for uid in others {
            let id = item_id(&tx, uid)?;
            if id != target_id {
                sources.push(id);
            }
        }
        join_items(&tx, target_id, &sources, &HashMap::new(), None)?;
        tx.execute(
            "UPDATE items SET grouping = 'user' WHERE id = ?1",
            [target_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Split files off an item: each blob in `hashes` becomes its own new inbox item.
    /// Returns the new items' uids.
    pub fn item_split(&mut self, uid: &str, hashes: &[ContentHash]) -> Result<Vec<String>> {
        let mut unique: Vec<ContentHash> = Vec::with_capacity(hashes.len());
        for hash in hashes {
            if !unique.contains(hash) {
                unique.push(*hash);
            }
        }
        let hashes = unique.as_slice();
        let tx = self.conn_mut().transaction()?;
        let id = item_id(&tx, uid)?;
        let owned = item_hashes(&tx, id)?;
        if hashes.iter().any(|h| !owned.contains(h)) {
            return Err(Error::Conflict(format!(
                "not every file belongs to item {uid}"
            )));
        }
        if owned.iter().all(|h| hashes.contains(h)) {
            return Err(Error::Conflict(
                "cannot split off every file of an item".into(),
            ));
        }
        let mut uids = Vec::new();
        for hash in hashes {
            let path: Option<String> = tx
                .query_row(
                    "SELECT min(path) FROM locations WHERE hash = ?1",
                    [hash],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            let title = path
                .as_deref()
                .map(crate::scan::title_from_path)
                .unwrap_or_else(|| hash.short(12));
            let new_uid = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO items(uid, title, grouping) VALUES (?1, ?2, 'user')",
                params![new_uid, title],
            )?;
            let new_id = tx.last_insert_rowid();
            tx.execute(
                "UPDATE blobs SET item_id = ?2, role = 'main', preferred = 1 WHERE hash = ?1",
                params![hash, new_id],
            )?;
            catalog::refresh_fts(&tx, [new_id])?;
            uids.push(new_uid);
        }
        // Keep one preferred main blob on the original item.
        let has_preferred: bool = tx.query_row(
            "SELECT count(*) > 0 FROM blobs WHERE item_id = ?1 AND preferred = 1",
            [id],
            |r| r.get(0),
        )?;
        if !has_preferred {
            tx.execute(
                "UPDATE blobs SET preferred = 1, role = 'main' WHERE hash = (
                   SELECT hash FROM blobs WHERE item_id = ?1
                   ORDER BY role = 'main' DESC, media_type IN ('application/pdf', 'application/epub+zip') DESC, hash
                   LIMIT 1)",
                [id],
            )?;
        }
        tx.execute("UPDATE items SET grouping = 'user' WHERE id = ?1", [id])?;
        catalog::refresh_fts(&tx, [id])?;
        tx.commit()?;
        Ok(uids)
    }
}

/// [`Catalog::item_assign_with`] inside the caller's transaction (no commit).
pub(crate) fn assign_with(
    tx: &Connection,
    uid: &str,
    place: &[i64],
    fields: &Map<String, Value>,
    options: &AssignOptions,
) -> Result<()> {
    let id = item_id(tx, uid)?;
    let mut nodes = Vec::with_capacity(place.len());
    for &node in place {
        let row = tx
            .query_row(
                "SELECT n.type_id, n.name, n.status FROM nodes n
                 JOIN node_types t ON t.id = n.type_id WHERE n.id = ?1 AND t.hierarchical",
                [node],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((type_id, name, status)) = row else {
            return Err(Error::NodeNotFound(node));
        };
        nodes.push(PathNode {
            id: node,
            type_id,
            name,
            status,
        });
    }
    let path = ontology::Paths::new(tx)?.order(nodes);
    if !options.teach.is_empty() {
        let reasons: Vec<Reason> = tx
            .query_row(
                "SELECT reasons FROM suggestions WHERE item_id = ?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let candidates = candidates_from(&reasons);
        for value in &options.teach {
            let wanted = normalize_name(value);
            let Some(candidate) = candidates
                .iter()
                .find(|c| normalize_name(&c.value) == wanted)
            else {
                return Err(Error::Conflict(format!(
                    "'{value}' is not a value analysis found for this item"
                )));
            };
            let Some(node) = path.iter().find(|n| n.type_id == candidate.level) else {
                return Err(Error::Conflict(format!(
                    "'{value}' is a {} and the chosen place has none",
                    candidate.level
                )));
            };
            if wanted.is_empty() {
                continue;
            }
            // Never re-route a confirmed value's name.
            let taken = ontology::find_value(tx, &node.type_id, value)?;
            let taken_by_confirmed = match taken {
                Some(other) if other != node.id => {
                    tx.query_row("SELECT status FROM nodes WHERE id = ?1", [other], |r| {
                        r.get::<_, String>(0)
                    })? == ontology::CONFIRMED
                }
                _ => false,
            };
            if !taken_by_confirmed {
                ontology::add_alias(tx, node.id, &wanted)?;
            }
        }
    }
    assign_user(tx, id, &path, fields)?;
    ontology::bump_rev(tx)?;
    Ok(())
}
