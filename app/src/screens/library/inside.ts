// "Inside books" search (indexing design §2.2): pure helpers for the results list, tested without
// a backend.
import type { InsideBook, InsideCitation, InsidePage, InsideQuery, ReadingStatus } from "../../api";
import type { ContentTarget } from "../../state/reader";
import type { ActiveFilter, View } from "../../state/store";

/** The search for `text` within what the browser shows: its view (list or place) and tag filters. */
export function insideQueryFor(view: View, filters: ActiveFilter[], text: string, reading: ReadingStatus | null): InsideQuery {
  const q: InsideQuery = { text: text.trim() };
  if (view.kind === "list") q.list = view.list;
  if (view.kind === "node") q.place = view.path;
  if (view.kind === "folder") q.folder = view.path;
  if (filters.length) q.tags = filters.map((f) => f.key);
  if (reading) q.reading = reading;
  return q;
}

/** "p. 195" when the PDF prints page numbers, else "page 197" (physical, counted from 1); "section" for an EPUB or text hit (its heading says where). */
export function pageLabel(c: Pick<InsideCitation, "page" | "label">): string {
  if (c.page == null) return "section";
  return c.label ? `p. ${c.label}` : `page ${c.page + 1}`;
}

export function matchesLabel(n: number): string {
  return n === 1 ? "1 match" : `${n.toLocaleString()} matches`;
}

/** The place of a book: "D&D › 5e › Core Rules". */
export const placeText = (place: string[]) => place.join(" › ");

/** The file name of a library-relative path. */
export const fileName = (path: string) => path.split("/").pop() ?? path;

/** A snippet cut into plain text and matched words (to show in bold). */
export function snippetParts(snippet: string, highlights: [number, number][]): { text: string; match: boolean }[] {
  const chars = Array.from(snippet);
  const out: { text: string; match: boolean }[] = [];
  let at = 0;
  for (const [s, e] of [...highlights].sort((a, b) => a[0] - b[0])) {
    const start = Math.max(at, Math.min(chars.length, s));
    const end = Math.max(start, Math.min(chars.length, e));
    if (start > at) out.push({ text: chars.slice(at, start).join(""), match: false });
    if (end > start) out.push({ text: chars.slice(start, end).join(""), match: true });
    at = end;
  }
  if (at < chars.length) out.push({ text: chars.slice(at).join(""), match: false });
  return out;
}

/** The matched words of a page's snippet, once each (found again and marked on the page). */
export function hitWords(page: Pick<InsidePage, "snippet" | "highlights">): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of snippetParts(page.snippet, page.highlights)) {
    const key = part.text.toLowerCase();
    if (!part.match || seen.has(key)) continue;
    seen.add(key);
    out.push(part.text);
  }
  return out;
}

/** What opening a hit asks the reader for: that file at that page, its words, and the search it came from. */
export function hitTarget(book: Pick<InsideBook, "itemUid">, page: InsidePage, query: string): ContentTarget {
  return {
    hash: page.citation.hash,
    at: page.at,
    highlight: hitWords(page),
    snippet: page.snippet,
    search: { text: query, uid: book.itemUid },
  };
}

/** Whether the pages of a book come from more than one file (then each hit names its file). */
export function severalFiles(pages: Pick<InsidePage, "citation">[]): boolean {
  return new Set(pages.map((p) => p.citation.hash)).size > 1;
}

/** The next hit to focus from `current` for a key, or null for another key. */
export function hitKey(key: string, current: number, count: number): number | null {
  if (count <= 0) return null;
  if (key === "ArrowDown") return Math.min(count - 1, current + 1);
  if (key === "ArrowUp") return Math.max(0, current - 1);
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  return null;
}
