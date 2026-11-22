// "Inside books" for the browser mock: every PDF (and the demo EPUB) gets made-up page text from a
// small pool of rulebook sentences, so `npm run dev` shows plausible results — books with printed
// page labels, several files of one item, a typo corrected ("grappel" → "grapple"), nothing found
// for "xyz". Deterministic: the same book always has the same pages.
import type { ContentAt, InsideBook, InsidePage, InsideQuery, InsideResults } from "../types";
import type { MItem } from "./data";
import { kindOf } from "./reader";

const SENTENCES = [
  "You can use the Attack action to make a special melee attack, a grapple. If you're able to make multiple attacks with the Attack action, this attack replaces one of them.",
  "The target of your grapple must be no more than one size larger than you, and it must be within your reach.",
  "A grappled creature can use its action to escape. To do so, it must succeed on a Strength or Dexterity check against your grapple.",
  "When you take the Hide action, make a Dexterity (Stealth) check. Until you are discovered or stop hiding, that check's total is contested.",
  "The ancient dragon keeps its lair deep below the mountain, among frozen waterfalls, old bones and the hoard it will not leave.",
  "Casting a spell at a higher level uses a spell slot of that level, and the spell grows stronger as described in its entry.",
  "Roll initiative to decide the order of turns in combat. Every participant makes a Dexterity check, and the highest goes first.",
  "Half cover gives a bonus to armor class and Dexterity saving throws. A target with total cover can't be targeted directly.",
  "A long rest is a period of extended downtime, at least eight hours long, during which a character sleeps or keeps watch.",
  "The map of the region shows the old trade road, the ruined watchtower and, beyond the pass, the frost giant citadel.",
  "Handout three is a letter sealed with black wax. It warns of the cult that meets in the tunnels beneath the city.",
  "Falling damage is one die of bludgeoning damage for every ten feet fallen, up to a maximum of twenty dice.",
  "You can make an opportunity attack when a hostile creature that you can see moves out of your reach.",
  "Darkvision lets a creature see in dim light within a certain range as if it were bright light, and in darkness as if it were dim light.",
];

/** Words of the pool, for close spellings. */
const VOCABULARY = Array.from(new Set(SENTENCES.join(" ").toLowerCase().match(/[a-z]{4,}/g) ?? []));

/** Pages of a demo PDF (as the mock reader draws them). */
const PDF_PAGES = 14;

function hash(s: string): number {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619) >>> 0;
  return h;
}

/** The made-up text of page `n` of the file with content `fileHash`: three sentences of the pool. */
function pageText(fileHash: string, n: number): string {
  const h = hash(`${fileHash}:${n}`);
  const picks = [h % SENTENCES.length, (h >>> 8) % SENTENCES.length, (h >>> 16) % SENTENCES.length];
  return Array.from(new Set(picks))
    .map((i) => SENTENCES[i])
    .join(" ");
}

const ROMAN = ["i", "ii", "iii", "iv"];

/** A printed page number for some books: front matter in roman numerals, then 1, 2, 3… */
function labelOf(fileHash: string, n: number): string | null {
  if (hash(fileHash) % 3 === 0) return null;
  return n < 2 ? ROMAN[n] : String(n - 1);
}

/** The forgiving form of a word: "grappling" and "grapple" share "grappl". */
const stem = (w: string) => w.slice(0, Math.max(4, w.length - 3));

function editDistance(a: string, b: string): number {
  const d = Array.from({ length: a.length + 1 }, (_, i) => [i, ...Array<number>(b.length).fill(0)]);
  for (let j = 1; j <= b.length; j++) d[0][j] = j;
  for (let i = 1; i <= a.length; i++)
    for (let j = 1; j <= b.length; j++) d[i][j] = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
  return d[a.length][b.length];
}

/** The query's words (phrases split, `-word` and `OR` left out: the mock keeps it simple). */
function words(text: string): string[] {
  return (text.toLowerCase().match(/-?[\p{L}\p{N}']+/gu) ?? []).filter((w) => !w.startsWith("-") && w !== "or");
}

/** Word ranges of `text` matching one of `stems`. */
function matchRanges(text: string, stems: string[]): [number, number][] {
  const out: [number, number][] = [];
  for (const m of text.matchAll(/[\p{L}\p{N}']+/gu)) {
    const w = m[0].toLowerCase();
    if (stems.some((s) => w.startsWith(s))) out.push([m.index, m.index + m[0].length]);
  }
  return out;
}

/** About 300 characters around the first match, with the matched words' ranges in it. */
function snippetOf(text: string, stems: string[]): { snippet: string; highlights: [number, number][] } {
  const all = matchRanges(text, stems);
  let from = Math.max(0, (all[0]?.[0] ?? 0) - 60);
  if (from > 0) from = text.indexOf(" ", from) + 1;
  let to = Math.min(text.length, from + 300);
  if (to < text.length) to = text.lastIndexOf(" ", to);
  const lead = from > 0 ? "…" : "";
  const snippet = lead + text.slice(from, to) + (to < text.length ? "…" : "");
  const highlights = all.filter(([s, e]) => s >= from && e <= to).map(([s, e]): [number, number] => [s - from + lead.length, e - from + lead.length]);
  return { snippet, highlights };
}

export interface MockSearchOptions {
  /** Items the browser's filters allow (view, tags, reading status). */
  items: MItem[];
  /** The place of an item, outermost first. */
  placeOf: (it: MItem) => string[];
  query: InsideQuery;
  /** `?demo=indexing`: still reading some files. */
  indexing?: boolean;
}

/** What "Inside books" finds in the mock library. */
export function mockSearchInside({ items, placeOf, query, indexing }: MockSearchOptions): InsideResults {
  let terms = words(query.text);
  const corrections: { from: string; to: string }[] = [];
  terms = terms.map((t) => {
    // Known: a word of the pool, the start of one, or one with another ending ("grappling").
    if (VOCABULARY.some((v) => v.startsWith(t) || t.startsWith(v.slice(0, Math.max(4, v.length - 1))))) return t;
    const close = t.length >= 4 ? VOCABULARY.filter((v) => editDistance(v, t) <= 2).sort((a, b) => editDistance(a, t) - editDistance(b, t))[0] : undefined;
    if (!close) return t;
    corrections.push({ from: t, to: close });
    return close;
  });
  const stems = terms.map(stem);
  const books: (InsideBook & { best: number })[] = [];
  let searched = 0;
  for (const it of items) {
    if (query.itemUid && it.uid !== query.itemUid) continue;
    const pages: (InsidePage & { score: number })[] = [];
    for (const f of it.files) {
      const kind = kindOf(f.path);
      if (!f.hash || (kind !== "pdf" && kind !== "epub") || (f.state !== "present" && f.state !== "pending")) continue;
      searched++;
      if (!stems.length) continue;
      const count = kind === "pdf" ? PDF_PAGES : 3;
      for (let n = 0; n < count; n++) {
        const text = pageText(f.hash, n);
        const textWords = text.toLowerCase().match(/[\p{L}\p{N}']+/gu) ?? [];
        // All words on the same page.
        if (!stems.every((s) => textWords.some((w) => w.startsWith(s)))) continue;
        const { snippet, highlights } = snippetOf(text, stems);
        const matches = matchRanges(text, stems).length;
        const label = kind === "pdf" ? labelOf(f.hash, n) : null;
        const at: ContentAt = kind === "pdf" ? { page: n } : { spine: n + 1, offset: 600 };
        pages.push({
          citation: { hash: f.hash, page: n, label, cite: `${f.hash}#p=${n}` },
          at,
          heading: kind === "pdf" && n > 0 ? `Chapter ${Math.ceil(n / 3)}` : null,
          snippet,
          highlights,
          matches,
          path: f.state === "present" ? f.path : null,
          fileType: kind === "pdf" ? "PDF" : "EPUB",
          onlineOnly: f.state === "pending",
          copies: it.duplicate ? 2 : 1,
          score: matches + (hash(`${f.hash}${n}${query.text}`) % 100) / 100,
        });
      }
    }
    if (!pages.length) continue;
    pages.sort((a, b) => b.score - a.score);
    const per = Math.max(1, query.pagesPerBook ?? 3);
    books.push({
      itemUid: it.uid,
      title: it.title,
      place: placeOf(it),
      onlineOnly: pages.slice(0, per).every((p) => p.onlineOnly),
      matchedPages: pages.length,
      morePages: pages.length > per,
      pages: pages.slice(0, per).map(({ score, ...p }) => (void score, p)),
      best: pages[0].score,
    });
  }
  books.sort((a, b) => b.best - a.best || a.title.localeCompare(b.title));
  const limit = Math.max(1, query.books ?? 50);
  return {
    state: "results",
    query: terms.join(" "),
    books: books.slice(0, limit).map(({ best, ...b }) => (void best, b)),
    moreBooks: books.length > limit,
    corrections,
    searched,
    indexing: indexing ? { indexed: Math.round(searched * 0.7), eligible: searched } : null,
  };
}
