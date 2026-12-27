//! Ontology and review commands: maps the core's tree, suggestions and node edits
//! (`archivist_core::{ontology, review}`) onto the frontend's `OntologyTree` and
//! `Proposals` shapes. Reads use the query connection; writes get the library's
//! write connection from the caller.

use crate::{
    clues, detail,
    dto::{
        AttachmentProposal, ItemProposal, NodeProposal, NodeRef, NodeType, OntologyNode,
        OntologyTree, Proposals, SuggestedNode,
    },
    items::db_err,
};
use archivist_core::{
    analyze::LevelSpec,
    ontology::{
        normalize::{normalize_name, similarity},
        CONFIRMED, PROPOSED,
    },
    AssignOptions, Catalog, Library, LibraryConfig, Schema, Suggestion, SuggestionCursor,
    SuggestionFilter, TreeNode,
};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

type Res<T> = Result<T, String>;

/// Example item titles shown per proposed node.
const EXAMPLES: usize = 3;
/// Merge hints shown per proposed node.
const SIMILAR: usize = 3;
/// Names at least this similar (normalized) are offered as merge targets.
const SIMILAR_MIN: f64 = 0.72;

/// Core write errors as plain sentences.
pub fn write_err(e: archivist_core::Error) -> String {
    use archivist_core::Error as E;
    match e {
        E::OrganizePending { .. } => crate::organize::INTERRUPTED.into(),
        E::InvalidJournal(detail) => crate::organize::invalid_journal(&detail),
        E::NodeNotFound(_) => "That tag no longer exists. Try refreshing.".into(),
        E::ItemNotFound(_) => "This item no longer exists. Try refreshing.".into(),
        E::Conflict(msg) | E::InvalidOntology(msg) => sentence_case(&msg),
        E::Sqlite(err)
            if err.to_string().contains("locked") || err.to_string().contains("busy") =>
        {
            "The library is busy right now. Please try again in a moment.".into()
        }
        other => format!("Archivist couldn't save that change ({other})."),
    }
}

pub fn sentence_case(msg: &str) -> String {
    // Core messages quote names with straight quotes; pair them up as curly ones.
    let mut open = true;
    let quoted: String = msg
        .trim()
        .chars()
        .map(|c| {
            if c == '\'' {
                open = !open;
                if open {
                    '”'
                } else {
                    '“'
                }
            } else {
                c
            }
        })
        .collect();
    let mut chars = quoted.chars();
    let mut out: String = match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => return "That change isn't possible.".into(),
    };
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

pub fn type_label(id: &str) -> String {
    match id {
        "system" => "Game system".into(),
        other => {
            let mut c = other.chars();
            match c.next() {
                Some(f) => f
                    .to_uppercase()
                    .chain(c)
                    .collect::<String>()
                    .replace('_', " "),
                None => String::new(),
            }
        }
    }
}

/// Hierarchy node types of the library, in level order.
pub fn node_levels(schema: &Schema) -> Vec<String> {
    LevelSpec::from_schema(schema)
        .into_iter()
        .map(|l| l.type_id)
        .collect()
}

fn flatten(node: &TreeNode, parent: &[i64], out: &mut Vec<OntologyNode>) {
    let mut path = parent.to_vec();
    path.push(node.id);
    out.push(OntologyNode {
        id: node.id,
        kind: node.type_id.clone(),
        name: node.name.clone(),
        path: path.clone(),
        count: node.items,
        pending: node.suggested,
        status: node.status.clone(),
    });
    for child in &node.children {
        flatten(child, &path, out);
    }
}

pub fn ontology_tree(catalog: &Catalog, config: &LibraryConfig) -> Res<OntologyTree> {
    let forest = catalog.ontology_tree().map_err(db_err)?;
    let mut nodes = Vec::new();
    for root in &forest {
        flatten(root, &[], &mut nodes);
    }
    let levels = node_levels(&config.schema);
    let mut types: Vec<NodeType> = levels
        .iter()
        .map(|id| NodeType {
            id: id.clone(),
            label: type_label(id),
            hierarchical: true,
        })
        .collect();
    // Free-tag types (none of the presets has one yet) follow the hierarchy.
    let mut seen: HashSet<&str> = levels.iter().map(String::as_str).collect();
    for n in &nodes {
        if seen.insert(n.kind.as_str()) {
            types.push(NodeType {
                id: n.kind.clone(),
                label: type_label(&n.kind),
                hierarchical: false,
            });
        }
    }
    Ok(OntologyTree { types, nodes })
}

/// Every pending suggestion, most confident first.
pub fn all_suggestions(catalog: &Catalog) -> Res<Vec<Suggestion>> {
    let filter = SuggestionFilter::default();
    let mut out = Vec::new();
    let mut after: Option<SuggestionCursor> = None;
    loop {
        let page = catalog
            .suggestions_list(&filter, after.as_ref(), archivist_core::review::MAX_PAGE)
            .map_err(db_err)?;
        out.extend(page.suggestions);
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(out),
        }
    }
}

fn node_ref(id: i64, kind: &str, name: &str) -> NodeRef {
    NodeRef {
        id,
        kind: kind.to_owned(),
        name: name.to_owned(),
    }
}

pub fn proposals_list(catalog: &Catalog, names: &clues::Names) -> Res<Proposals> {
    let suggestions = all_suggestions(catalog)?;
    let shelf = catalog.shelf().map_err(db_err)?;
    let mut items = Vec::with_capacity(suggestions.len());
    // Example titles per node (for every node on a suggested path).
    let mut examples: HashMap<i64, Vec<String>> = HashMap::new();
    for s in &suggestions {
        let title = suggested_title(s);
        for n in &s.path {
            let list = examples.entry(n.id).or_default();
            if list.len() < EXAMPLES && !list.contains(&title) {
                list.push(title.clone());
            }
        }
        let Some(d) = catalog.item_get(&s.uid).map_err(db_err)? else {
            continue; // deleted meanwhile
        };
        let mut summary = crate::items::to_summary(&d, shelf);
        summary.title = title;
        summary.path = s
            .path
            .iter()
            .map(|n| node_ref(n.id, &n.type_id, &n.name))
            .collect();
        if let Value::Object(fields) = &s.fields {
            for (k, v) in fields {
                if let Some(text) = scalar(v) {
                    summary.fields.insert(k.clone(), text);
                }
            }
        }
        items.push(ItemProposal {
            id: s.item_id,
            item: summary,
            suggestion: s
                .path
                .iter()
                .map(|n| SuggestedNode {
                    id: n.id,
                    kind: n.type_id.clone(),
                    name: n.name.clone(),
                    is_new: n.status == PROPOSED,
                })
                .collect(),
            confidence: s.confidence,
            missing: s.missing.clone(),
            confident: s.confident(),
            signals: clues::from_reasons(&s.reasons, &s.fields, &crumbs(&s.path), names),
            teach: archivist_core::teach_candidates(s),
            file_name: detail::main_file(&d)
                .map(|p| p.rsplit('/').next().unwrap_or(p).to_owned())
                .unwrap_or_default(),
        });
    }
    Ok(Proposals {
        nodes: node_proposals(catalog, &examples)?,
        items,
        attachments: attachment_proposals(catalog)?,
    })
}

/// Late files of decided items waiting in review (review C9).
fn attachment_proposals(catalog: &Catalog) -> Res<Vec<AttachmentProposal>> {
    Ok(catalog
        .attachments_list()
        .map_err(db_err)?
        .into_iter()
        .map(|a| AttachmentProposal {
            hash: a.hash.to_string(),
            path: a.path,
            state: a.state,
            role: a.role,
            item_uid: a.item_uid,
            item_title: a.item_title,
            file_item_uid: a.file_item_uid,
        })
        .collect())
}

/// Keep (`keep`) or undo a late file: an added file stays or is split off, an offered
/// one is joined or kept separate. Returns the uid of the item the file belongs to.
pub fn attachment_decide(catalog: &mut Catalog, hash: &str, keep: bool) -> Res<String> {
    let hash = archivist_core::hash::ContentHash::parse(hash)
        .ok_or_else(|| "That file is not known.".to_owned())?;
    catalog.attachment_decide(&hash, keep).map_err(write_err)
}

/// `(type, name)` pairs of a node path, for clue sentences.
pub fn crumbs(path: &[archivist_core::PathNode]) -> Vec<(&str, &str)> {
    path.iter()
        .map(|n| (n.type_id.as_str(), n.name.as_str()))
        .collect()
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// The title the item will get when its suggestion is accepted.
fn suggested_title(s: &Suggestion) -> String {
    s.fields
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&s.title)
        .to_owned()
}

/// Proposed nodes with context. Nodes that look like a sibling (merge hints) come
/// first, then by number of items.
fn node_proposals(
    catalog: &Catalog,
    examples: &HashMap<i64, Vec<String>>,
) -> Res<Vec<NodeProposal>> {
    let forest = catalog.ontology_tree().map_err(db_err)?;
    let mut rows = Vec::new();
    for root in &forest {
        flatten(root, &[], &mut rows);
    }
    // A value shows once per parent in the tree; here once, with all its items.
    let mut flat: Vec<OntologyNode> = Vec::new();
    let mut at: HashMap<i64, usize> = HashMap::new();
    for row in rows {
        match at.get(&row.id) {
            Some(&i) => {
                flat[i].count += row.count;
                flat[i].pending += row.pending;
            }
            None => {
                at.insert(row.id, flat.len());
                flat.push(row);
            }
        }
    }
    // Values of one type are compared for similarity hints.
    let mut siblings: HashMap<&str, Vec<&OntologyNode>> = HashMap::new();
    for n in &flat {
        siblings.entry(n.kind.as_str()).or_default().push(n);
    }
    let mut out = Vec::new();
    for n in flat.iter().filter(|n| n.status == PROPOSED) {
        let item_count = n.count + n.pending;
        if item_count == 0 {
            continue;
        }
        let parent_path = n.path[..n.path.len() - 1]
            .iter()
            .filter_map(|id| at.get(id).map(|&i| &flat[i]))
            .map(|p| node_ref(p.id, &p.kind, &p.name))
            .collect();
        let key = normalize_name(&n.name);
        let mut similar: Vec<(bool, f64, &OntologyNode)> = siblings
            .get(n.kind.as_str())
            .into_iter()
            .flatten()
            .filter(|o| o.id != n.id)
            .filter_map(|o| {
                let score = name_likeness(&key, &normalize_name(&o.name));
                (score >= SIMILAR_MIN).then_some((o.status == CONFIRMED, score, *o))
            })
            .collect();
        // Confirmed first, then the closest, then the bigger node.
        similar.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(b.1.total_cmp(&a.1))
                .then((b.2.count + b.2.pending).cmp(&(a.2.count + a.2.pending)))
        });
        // Only hint at a proposed twin from one side: the smaller node merges into the
        // bigger one (ties: the newer into the older).
        similar.retain(|(confirmed, _, o)| {
            *confirmed || {
                let (mine, theirs) = (item_count, o.count + o.pending);
                theirs > mine || (theirs == mine && o.id < n.id)
            }
        });
        out.push(NodeProposal {
            node: n.clone(),
            parent_path,
            item_count,
            examples: examples.get(&n.id).cloned().unwrap_or_default(),
            similar: similar
                .into_iter()
                .take(SIMILAR)
                .map(|(_, _, o)| node_ref(o.id, &o.kind, &o.name))
                .collect(),
        });
    }
    out.sort_by(|a, b| {
        a.similar
            .is_empty()
            .cmp(&b.similar.is_empty())
            .then(b.item_count.cmp(&a.item_count))
            .then(a.node.name.cmp(&b.node.name))
    });
    Ok(out)
}

/// Similarity of two normalized names: fuzzy match, or one name being the other plus
/// extra words ("marvel" / "marvel comics").
fn name_likeness(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let fuzzy = similarity(a, b);
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let contained = short.len() >= 3
        && (long.starts_with(&format!("{short} ")) || long.ends_with(&format!(" {short}")));
    if contained {
        fuzzy.max(0.8)
    } else {
        fuzzy
    }
}

// ---- Writes ------------------------------------------------------------------------

/// Pending suggestions of the given item ids.
fn suggestions_by_id(catalog: &Catalog, ids: &[i64]) -> Res<Vec<Suggestion>> {
    let wanted: HashSet<i64> = ids.iter().copied().collect();
    Ok(all_suggestions(catalog)?
        .into_iter()
        .filter(|s| wanted.contains(&s.item_id))
        .collect())
}

/// Accept suggestions (`place == None`) or place the items at `place`, a tree row's
/// values (a user correction that keeps the suggested fields). Items without a pending suggestion
/// (already reviewed) are skipped. Returns the number placed.
pub fn proposal_accept(
    catalog: &mut Catalog,
    ids: &[i64],
    place: Option<&[i64]>,
    teach: &[String],
) -> Res<usize> {
    let options = AssignOptions {
        teach: teach.to_vec(),
    };
    for node in place.unwrap_or_default() {
        if catalog.node_get(*node).map_err(db_err)?.is_none() {
            return Err("That place no longer exists. Please pick another one.".into());
        }
    }
    let mut placed = 0;
    for s in suggestions_by_id(catalog, ids)? {
        match place {
            None => {
                if s.path.is_empty() {
                    continue; // nothing to accept; the UI offers "Change" for these
                }
                catalog.suggestion_accept(&s.uid).map_err(write_err)?;
            }
            Some(place) => {
                let fields: Map<String, Value> = match s.fields {
                    Value::Object(map) => map,
                    _ => Map::new(),
                };
                catalog
                    .item_assign_with(&s.uid, place, &fields, &options)
                    .map_err(write_err)?;
            }
        }
        placed += 1;
    }
    Ok(placed)
}

/// Place an item by a path of names, outermost first, creating missing places
/// (confirmed). Used by the place picker for new places, including items that have no
/// suggestion to start from (F3). Keeps the suggested fields when there is a
/// suggestion. Returns the place's values.
pub fn item_assign_path(
    library: &mut Library,
    uid: &str,
    names: &[String],
    teach: &[String],
) -> Res<Vec<i64>> {
    let names: Vec<&str> = names
        .iter()
        .map(|n| n.trim())
        .filter(|n| !n.is_empty())
        .collect();
    if names.is_empty() {
        return Err("Please type a name.".into());
    }
    let fields: Map<String, Value> = match library
        .catalog()
        .suggestion_get(uid)
        .map_err(db_err)?
        .map(|s| s.fields)
    {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let options = AssignOptions {
        teach: teach.to_vec(),
    };
    library
        .item_assign_path_with(uid, &names, fields, &options)
        .map_err(write_err)
}

/// Suggest again for the undecided items after a placement, so items like the one
/// just placed follow it (the core's `Library::refresh_suggestions`).
pub fn refresh_suggestions(library: &mut Library) -> Res<()> {
    library.refresh_suggestions().map(|_| ()).map_err(write_err)
}

pub fn proposal_reject(catalog: &mut Catalog, ids: &[i64]) -> Res<usize> {
    let mut n = 0;
    for s in suggestions_by_id(catalog, ids)? {
        catalog.suggestion_reject(&s.uid).map_err(write_err)?;
        n += 1;
    }
    Ok(n)
}

pub fn node_create(catalog: &mut Catalog, kind: &str, name: &str) -> Res<OntologyNode> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Please type a name.".into());
    }
    if let Some(existing) = catalog.node_find(kind, name).map_err(db_err)? {
        // Picking an existing name is what the user meant: reuse it.
        let node = catalog
            .node_get(existing)
            .map_err(db_err)?
            .ok_or("That tag no longer exists. Try refreshing.")?;
        return Ok(OntologyNode {
            id: node.id,
            kind: node.type_id,
            name: node.name,
            path: vec![node.id],
            count: 0,
            pending: 0,
            status: node.status,
        });
    }
    let id = catalog
        .node_create(kind, name, CONFIRMED)
        .map_err(write_err)?;
    Ok(OntologyNode {
        id,
        kind: kind.to_owned(),
        name: name.to_owned(),
        path: vec![id],
        count: 0,
        pending: 0,
        status: CONFIRMED.into(),
    })
}

pub fn node_rename(catalog: &mut Catalog, id: i64, name: &str) -> Res<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Please type a name.".into());
    }
    let node = catalog
        .node_get(id)
        .map_err(db_err)?
        .ok_or("That tag no longer exists. Try refreshing.")?;
    if let Some(other) = catalog
        .node_find(&node.type_id, name)
        .map_err(db_err)?
        .filter(|other| *other != id)
    {
        let other = catalog.node_get(other).map_err(db_err)?;
        let other = other.map(|o| o.name).unwrap_or_else(|| name.to_owned());
        return Err(format!(
            "There's already a {} called “{other}”. Use “Merge into…” to combine them.",
            type_label(&node.type_id).to_lowercase()
        ));
    }
    catalog.node_rename(id, name).map_err(write_err)
}

pub fn node_merge(catalog: &mut Catalog, id: i64, into_id: i64) -> Res<()> {
    if id == into_id {
        return Ok(());
    }
    catalog.node_merge(&[id], into_id).map_err(write_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn likeness() {
        assert!(name_likeness("marvel", "marvel comics") >= SIMILAR_MIN);
        assert!(name_likeness("boom studios", "boom studios") >= SIMILAR_MIN);
        assert!(name_likeness("image", "dark horse") < SIMILAR_MIN);
        assert!(name_likeness("saga", "sagas of x") < SIMILAR_MIN);
    }

    #[test]
    fn friendly_errors() {
        assert_eq!(
            sentence_case("cannot merge a publisher into a series"),
            "Cannot merge a publisher into a series."
        );
        assert_eq!(
            sentence_case("a series named 'X' already exists there"),
            "A series named “X” already exists there."
        );
    }
}
