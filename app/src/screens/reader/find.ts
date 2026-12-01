// Opening the reader at a search hit or a citation (indexing design §6.4): where to start, and the
// matched words found again on that page — PDF pages by the helper's text search, EPUB sections by
// foliate's — with the moves between them. Pure helpers, so the logic is tested without a book.
import type { ContentAt, InsideResults } from "../../api";

/** What the reader was asked to show besides the book: the hit's words and snippet, and notes. */
export interface Hit {
  /** Where to open. */
  at: ContentAt;
  /** The matched words to find again on that page. */
  highlight: string[];
  /** The hit's snippet, shown when the words can't be found on the page. */
  snippet?: string;
  /** The content was replaced: this is its newest version. */
  newerVersion?: boolean;
  /** The other matching pages of this file, in page order: the reader moves between them. */
  pages?: HitPage[];
}

/** One matching page of the file a hit opened. */
export interface HitPage {
  at: ContentAt;
  /** Its matched words. */
  highlight: string[];
  snippet?: string;
  /** How many matches it has (the reader's own find counts them). */
  matches?: number;
}

/**
 * The matching pages of the file with content `hash` in a search restricted to its book, in
 * reading order (PDF pages, then EPUB sections by spine and offset), each once.
 */
export function hitPagesFrom(results: InsideResults, hash: string, words: (p: { snippet: string; highlights: [number, number][] }) => string[]): HitPage[] {
  if (results.state !== "results") return [];
  const seen = new Set<string>();
  const out: HitPage[] = [];
  for (const book of results.books)
    for (const p of book.pages) {
      if (p.citation.hash !== hash) continue;
      const key = JSON.stringify(p.at);
      if (seen.has(key)) continue;
      seen.add(key);
      out.push({ at: p.at, highlight: words(p), snippet: p.snippet });
    }
  const order = (at: ContentAt) => ("page" in at ? [at.page, 0] : [at.spine, at.offset]);
  return out.sort((a, b) => {
    const [x1, y1] = order(a.at);
    const [x2, y2] = order(b.at);
    return x1 - x2 || y1 - y2;
  });
}

/** The matching page after (`dir` 1) or before (-1) page `from`, or null at the end. */
export function nextHitPage(pages: readonly number[], from: number, dir: 1 | -1): number | null {
  const found = dir > 0 ? pages.find((p) => p > from) : [...pages].reverse().find((p) => p < from);
  return found ?? null;
}

/**
 * "Page 2 of 6 with matches", or "6 pages with matches" when the reader is on none of them. An
 * EPUB counts its matching spine documents: `unit` "chapter".
 */
export function hitPagesSummary(index: number, count: number, unit: "page" | "chapter" = "page"): string {
  const Unit = unit === "page" ? "Page" : "Chapter";
  return index >= 0 ? `${Unit} ${index + 1} of ${count} with matches` : `${count} ${unit}s with matches`;
}

/**
 * An EPUB's matching places grouped by spine document, in spine order: the first place of each
 * (where the reader goes when it moves to that chapter). The marks of a chapter cover all of its
 * matching sections, so the reader moves between chapters, not sections.
 */
export function hitChapters(pages: readonly HitPage[] | undefined): { spine: number; page: HitPage }[] {
  const out = new Map<number, HitPage>();
  for (const p of pages ?? []) {
    if (!("spine" in p.at) || !Number.isFinite(p.at.spine)) continue;
    const have = out.get(p.at.spine);
    if (!have || ("spine" in have.at && p.at.offset < have.at.offset)) out.set(p.at.spine, p);
  }
  return [...out.entries()].sort((a, b) => a[0] - b[0]).map(([spine, page]) => ({ spine, page }));
}


export const NEWER_VERSION = "Opened the newer version of this file; the page may have moved.";
export const NOT_FOUND = "The words couldn’t be marked on this page.";

/** The page a PDF or comic opens at for `at` (clamped to the book), or null for another kind of position. */
export function startPage(at: ContentAt | undefined, pages: number): number | null {
  if (!at || !("page" in at) || !Number.isFinite(at.page) || pages <= 0) return null;
  return Math.max(0, Math.min(pages - 1, Math.floor(at.page)));
}

/** The next match from `current` in direction `dir`, going round at the ends. */
export function stepMatch(current: number, count: number, dir: 1 | -1): number {
  if (count <= 0) return 0;
  return (((current + dir) % count) + count) % count;
}

/**
 * The key that moves between matches while the page's matches are showing: Down / Enter → next,
 * Up / Shift+Enter → previous (Left and Right still turn pages). Null for any other key.
 */
export function matchKey(e: { key: string; shiftKey?: boolean; altKey?: boolean; ctrlKey?: boolean; metaKey?: boolean }): 1 | -1 | null {
  if (e.altKey || e.ctrlKey || e.metaKey) return null;
  if (e.key === "ArrowDown") return 1;
  if (e.key === "ArrowUp") return -1;
  if (e.key === "Enter" || e.key === "F3") return e.shiftKey ? -1 : 1;
  return null;
}

/** Terms searched at most, characters of a term, and matches kept: the helper's caps (serve.rs). */
export const MAX_TERMS = 16;
export const MAX_TERM_CHARS = 100;
export const MAX_MATCHES = 256;

/** The terms worth searching for: trimmed, whitespace collapsed, no blanks or repeats (ignoring case), capped. */
export function cleanTerms(terms: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const t of terms) {
    const term = Array.from(t.split(/\s+/).filter(Boolean).join(" ")).slice(0, MAX_TERM_CHARS).join("").trim();
    const key = term.toLowerCase();
    if (!term || seen.has(key)) continue;
    seen.add(key);
    out.push(term);
    if (out.length >= MAX_TERMS) break;
  }
  return out;
}

/** Whether a term is searched as whole words (words of letters and digits), as the PDF helper does. */
export function wholeWords(term: string): boolean {
  return Array.from(term).length >= 2 && /^[\p{L}\p{N}\s'’-]+$/u.test(term);
}

/** CSS position of a match rectangle ([left, top, right, bottom] fractions of the page) over the drawn page. */
export function rectStyle([l, t, r, b]: [number, number, number, number]) {
  const pct = (v: number) => `${(Math.max(0, Math.min(1, v)) * 100).toFixed(3)}%`;
  return { left: pct(l), top: pct(t), width: pct(Math.max(0, r - l)), height: pct(Math.max(0, b - t)) };
}

/** What the find bar says: "2 of 5", or why nothing is marked. */
export function findSummary(state: { status: "searching" | "done" | "failed"; count: number; current: number }): string {
  if (state.status === "searching") return "Finding the words on this page…";
  if (state.count === 0) return NOT_FOUND;
  return `${state.current + 1} of ${state.count}`;
}

// ---- EPUB: character offsets into a spine document's text ---------------------------------------

/**
 * The text nodes a spine document's character offsets count (§6.3): text and CDATA under `<body>`
 * in document order, script and style left out — the same nodes foliate's search walks.
 */
export function textNodes(doc: Document): Text[] {
  const root = doc.body ?? doc.documentElement;
  if (!root) return [];
  const view = (doc.defaultView ?? globalThis) as unknown as { NodeFilter?: typeof NodeFilter };
  const NF = view.NodeFilter ?? NodeFilter;
  const walker = doc.createTreeWalker(root, NF.SHOW_ELEMENT | NF.SHOW_TEXT | NF.SHOW_CDATA_SECTION, {
    acceptNode(node) {
      if (node.nodeType === 1) {
        const name = (node as Element).tagName.toLowerCase();
        return name === "script" || name === "style" ? NF.FILTER_REJECT : NF.FILTER_SKIP;
      }
      return NF.FILTER_ACCEPT;
    },
  });
  const out: Text[] = [];
  for (let n = walker.nextNode(); n; n = walker.nextNode()) out.push(n as Text);
  return out;
}

/** The text node and offset in it at character `offset` of the document's text (clamped to its end). */
export function pointAtOffset(doc: Document, offset: number): { node: Text; offset: number } | null {
  const nodes = textNodes(doc);
  if (!nodes.length) return null;
  let left = Math.max(0, Math.floor(offset));
  for (const node of nodes) {
    const len = node.nodeValue?.length ?? 0;
    if (left < len) return { node, offset: left };
    left -= len;
  }
  const last = nodes[nodes.length - 1];
  return { node: last, offset: last.nodeValue?.length ?? 0 };
}

/** A collapsed range at character `offset` of the document's text: where an EPUB hit opens. */
export function rangeAtOffset(doc: Document, offset: number): Range | null {
  const point = pointAtOffset(doc, offset);
  if (!point) return null;
  const range = doc.createRange();
  range.setStart(point.node, point.offset);
  range.collapse(true);
  return range;
}

/** Character offset of a range's start in the document's text (the inverse of `pointAtOffset`). */
export function offsetOf(doc: Document, node: Node, offset: number): number {
  let sum = 0;
  for (const n of textNodes(doc)) {
    if (n === node) return sum + offset;
    sum += n.nodeValue?.length ?? 0;
  }
  return sum;
}

/**
 * The matches of `terms` in one EPUB section, in document order, as the PDF helper finds them on a
 * page: whole words when a term is made of words, anywhere when that finds nothing for a term of four
 * or more characters; repeats dropped; at most `MAX_MATCHES`. `search` runs foliate's matcher.
 */
export function collectMatches(terms: readonly string[], search: (term: string, whole: boolean) => Iterable<Range>): Range[] {
  const found: Range[] = [];
  for (const term of cleanTerms(terms)) {
    const whole = wholeWords(term);
    let ranges = take(search(term, whole), MAX_MATCHES);
    if (!ranges.length && whole && Array.from(term).length >= 4) ranges = take(search(term, false), MAX_MATCHES);
    found.push(...ranges);
  }
  found.sort((a, b) => a.compareBoundaryPoints(Range.START_TO_START, b) || a.compareBoundaryPoints(Range.END_TO_END, b));
  const out: Range[] = [];
  for (const r of found) {
    const last = out[out.length - 1];
    if (last && last.compareBoundaryPoints(Range.START_TO_START, r) === 0 && last.compareBoundaryPoints(Range.END_TO_END, r) === 0) continue;
    out.push(r);
    if (out.length >= MAX_MATCHES) break;
  }
  return out;
}

function take<T>(items: Iterable<T>, n: number): T[] {
  const out: T[] = [];
  for (const item of items) {
    if (out.length >= n) break;
    out.push(item);
  }
  return out;
}

/** The match to show first: the first one starting at or after the hit's offset, else the last one. */
export function firstMatchFrom(starts: number[], offset: number): number {
  if (!starts.length) return 0;
  const i = starts.findIndex((s) => s >= offset);
  return i === -1 ? starts.length - 1 : i;
}

// ---- The reader's own find (Ctrl+F): the whole book, no index needed ----------------------------

/** How the reader's own search of the book is going. */
export interface BookFind {
  /** The words searched for (empty: nothing searched yet). */
  terms: string[];
  /** The matching places found so far, in reading order (a PDF page, an EPUB chapter). */
  pages: HitPage[];
  /** Pages or chapters searched so far, of `total`. */
  done: number;
  total: number;
  /** Still searching. */
  searching: boolean;
  failed: boolean;
}

/** Where a matching place is in the book: its page, or its chapter's spine index. */
export const placeOf = (p: HitPage) => ("page" in p.at ? p.at.page : p.at.spine);

/** `pages` with `more` added, in reading order (the search goes round from where the reader is). */
export function addPlaces(pages: readonly HitPage[], more: readonly HitPage[]): HitPage[] {
  return [...pages, ...more].sort((a, b) => placeOf(a) - placeOf(b));
}

/**
 * One count for the whole book: the match shown (`current` on the place at `here`) among all of
 * them, in reading order; `index` is null when the place on screen has none.
 */
export function bookMatch(pages: readonly HitPage[], here: number | null, current: number): { index: number | null; total: number } {
  let before = 0;
  let index: number | null = null;
  for (const p of pages) {
    const n = p.matches ?? 1;
    if (placeOf(p) === here) index = before + Math.min(current, n - 1);
    before += n;
  }
  return { index, total: before };
}

/** "3 of 47" (of the matches found so far), "47 matches" off them, or null before any. */
export function bookMatchText(m: { index: number | null; total: number }): string | null {
  if (!m.total) return null;
  if (m.index == null) return `${m.total.toLocaleString()} ${m.total === 1 ? "match" : "matches"}`;
  return `${(m.index + 1).toLocaleString()} of ${m.total.toLocaleString()}`;
}

/** What the find bar says about the book's search, or null when its counts say enough. */
export function bookFindMessage(f: BookFind | null, unit: "page" | "chapter"): string | null {
  if (!f || !f.terms.length) return null;
  if (f.failed) return "Couldn’t search this book.";
  if (f.searching) return `Searching ${unit} ${Math.min(f.done + 1, f.total).toLocaleString()} of ${f.total.toLocaleString()}…`;
  if (!f.pages.length) return unit === "page" ? "Not found in this book. A scanned PDF has no text to search." : "Not found in this book.";
  return null;
}
/** The first matching place at or after `from` (page, or spine index), else the first of all. */
export function firstFrom(pages: readonly HitPage[], from: number): HitPage | undefined {
  const pos = (p: HitPage) => ("page" in p.at ? p.at.page : p.at.spine);
  return pages.find((p) => pos(p) >= from) ?? pages[0];
}
