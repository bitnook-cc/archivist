//! Shared helpers: paths, the working text store, a seeded PRNG, statistics.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};

/// Where everything generated lives (gitignored).
#[derive(Clone, Debug)]
pub struct Paths {
    pub data: PathBuf,
}

impl Paths {
    pub fn new(data: &Path) -> Self {
        Paths {
            data: data.to_path_buf(),
        }
    }
    /// Compressed page text, the "extracted text" every build starts from.
    pub fn text_store(&self) -> PathBuf {
        self.data.join("text.sqlite3")
    }
    /// Corpus-side facts that are not part of either engine's store: document id → hash,
    /// titles for readable output, the heading proxy cases.
    pub fn corpus_map(&self) -> PathBuf {
        self.data.join("corpus-map.sqlite3")
    }
    pub fn tantivy_dir(&self, label: &str) -> PathBuf {
        self.data.join(format!("tantivy-{label}"))
    }
    pub fn fts_db(&self, label: &str) -> PathBuf {
        self.data.join(format!("fts-{label}.sqlite3"))
    }
    pub fn results(&self, name: &str) -> PathBuf {
        self.data.join(format!("result-{name}.json"))
    }
}

pub fn open_rw(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    Ok(conn)
}

pub fn open_ro(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("open {} read-only", path.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    Ok(conn)
}

/// The synthetic row id shared by the text store and the FTS5 tables:
/// `doc_ord << 16 | n` (no corpus book has more than 65,535 pages). Encoding the book in
/// the row id lets FTS5 filter by book without a lookup per matching row.
pub fn unit_id(doc_ord: i64, n: i64) -> i64 {
    (doc_ord << 16) | n
}

pub fn unit_doc_ord(id: i64) -> i64 {
    id >> 16
}

/// One book (one content hash) in the text store.
#[derive(Clone, Debug)]
pub struct DocRow {
    pub ord: i64,
    pub hash: Vec<u8>,
}

/// Books of the text store, ordered by `ord`. `every` > 1 selects a deterministic subset
/// (every k-th book by ord).
pub fn load_docs(text: &Connection, every: usize) -> Result<Vec<DocRow>> {
    let mut stmt = text.prepare("SELECT ord, hash FROM docs ORDER BY ord")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(DocRow {
                ord: r.get(0)?,
                hash: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .enumerate()
        .filter(|(i, _)| every <= 1 || i % every == 0)
        .map(|(_, d)| d)
        .collect())
}

/// Decompressed pages `(n, text)` of one book.
pub fn load_pages(
    stmt: &mut rusqlite::Statement<'_>,
    doc_ord: i64,
    decomp: &mut zstd::bulk::Decompressor<'_>,
) -> Result<Vec<(i64, String)>> {
    let lo = unit_id(doc_ord, 0);
    let hi = unit_id(doc_ord + 1, 0);
    let mut out = Vec::new();
    let mut rows = stmt.query([lo, hi])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let blob = r.get_ref(1)?.as_blob()?;
        let size = zstd::zstd_safe::get_frame_content_size(blob)
            .ok()
            .flatten()
            .unwrap_or(1 << 20) as usize;
        let bytes = decomp.decompress(blob, size.max(1))?;
        out.push((id & 0xFFFF, String::from_utf8(bytes)?));
    }
    Ok(out)
}

pub const PAGES_SQL: &str = "SELECT id, text FROM units WHERE id >= ?1 AND id < ?2 ORDER BY id";

/// SplitMix64: tiny, seeded, reproducible.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
    /// `k` distinct items, deterministic for a given seed and input order.
    pub fn sample<T: Clone>(&mut self, items: &[T], k: usize) -> Vec<T> {
        let mut idx: Vec<usize> = (0..items.len()).collect();
        let k = k.min(items.len());
        for i in 0..k {
            let j = i + self.below(idx.len() - i);
            idx.swap(i, j);
        }
        idx[..k].iter().map(|&i| items[i].clone()).collect()
    }
}

/// Percentile (nearest rank) in milliseconds.
pub fn percentile(samples: &[Duration], p: f64) -> f64 {
    if samples.is_empty() {
        return f64::NAN;
    }
    let mut ms: Vec<f64> = samples.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
    ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let rank = ((p / 100.0) * ms.len() as f64).ceil() as usize;
    ms[rank.clamp(1, ms.len()) - 1]
}

pub fn dir_size(path: &Path) -> Result<u64> {
    let mut total = 0;
    if path.is_file() {
        return Ok(path.metadata()?.len());
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        total += if meta.is_dir() {
            dir_size(&entry.path())?
        } else {
            meta.len()
        };
    }
    Ok(total)
}

/// Size of an SQLite database including a leftover WAL.
pub fn sqlite_size(path: &Path) -> Result<u64> {
    let mut total = path.metadata()?.len();
    for suffix in ["-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{}", path.display(), suffix));
        if let Ok(m) = p.metadata() {
            total += m.len();
        }
    }
    Ok(total)
}

pub fn write_json(path: &Path, value: &serde_json::Value) -> Result<()> {
    std::fs::write(path, serde_json::to_string_pretty(value)?)?;
    eprintln!("wrote {}", path.display());
    Ok(())
}

/// Levenshtein distance with adjacent transposition counted as 1 (optimal string
/// alignment), on chars.
pub fn osa_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = v;
        }
    }
    d[n][m]
}
