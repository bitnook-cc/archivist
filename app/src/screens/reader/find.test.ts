import { describe, expect, it } from "vitest";
import {
  cleanTerms,
  collectMatches,
  findSummary,
  firstMatchFrom,
  hitChapters,
  hitPagesFrom,
  hitPagesSummary,
  matchKey,
  nextHitPage,
  MAX_TERM_CHARS,
  MAX_TERMS,
  NOT_FOUND,
  offsetOf,
  pointAtOffset,
  rangeAtOffset,
  rectStyle,
  startPage,
  stepMatch,
  textNodes,
  wholeWords,
} from "./find";

/** A spine document like an EPUB chapter, with a script and a style that offsets leave out. */
function chapter() {
  const doc = new DOMParser().parseFromString(
    `<html><head><title>Rain</title><style>p { color: red }</style></head><body><h1>Rain</h1>` +
      `<p>The rain had <em>started</em>.</p><script>var rain = 1;</script><p>It drummed on the skylight; rain again.</p></body></html>`,
    "text/html",
  );
  return doc;
}

describe("where a hit opens", () => {
  it("is the hit's page, clamped to the book", () => {
    expect(startPage({ page: 3 }, 10)).toBe(3);
    expect(startPage({ page: 30 }, 10)).toBe(9);
    expect(startPage({ page: -2 }, 10)).toBe(0);
    expect(startPage({ page: 2.7 }, 10)).toBe(2);
    expect(startPage({ spine: 1, offset: 0 }, 10)).toBeNull();
    expect(startPage(undefined, 10)).toBeNull();
    expect(startPage({ page: 1 }, 0)).toBeNull();
  });

  it("counts an EPUB offset in the text under <body>, script and style left out", () => {
    const doc = chapter();
    const text = textNodes(doc)
      .map((n) => n.nodeValue)
      .join("");
    expect(text).toBe("RainThe rain had started.It drummed on the skylight; rain again.");
    // Offset 4 is the start of "The"; "started" is inside <em>.
    const at = pointAtOffset(doc, 4)!;
    expect(at.node.nodeValue).toBe("The rain had ");
    expect(at.offset).toBe(0);
    const inside = pointAtOffset(doc, text.indexOf("started") + 2)!;
    expect(inside.node.nodeValue).toBe("started");
    expect(inside.offset).toBe(2);
    // The script's text is not counted: "It" follows "started." directly.
    const it2 = pointAtOffset(doc, text.indexOf("It drummed"))!;
    expect(it2.node.nodeValue?.startsWith("It drummed")).toBe(true);
    expect(it2.offset).toBe(0);
    // Past the end: the end of the last text.
    const end = pointAtOffset(doc, 10_000)!;
    expect(end.offset).toBe(end.node.nodeValue!.length);
  });

  it("is a collapsed range there, and offsets of ranges come back", () => {
    const doc = chapter();
    const offset = 20;
    const range = rangeAtOffset(doc, offset)!;
    expect(range.collapsed).toBe(true);
    expect(offsetOf(doc, range.startContainer, range.startOffset)).toBe(offset);
    expect(rangeAtOffset(new DOMParser().parseFromString("<html><body></body></html>", "text/html"), 3)).toBeNull();
  });
});

describe("moving between matches", () => {
  it("goes round at the ends", () => {
    expect(stepMatch(0, 3, 1)).toBe(1);
    expect(stepMatch(2, 3, 1)).toBe(0);
    expect(stepMatch(0, 3, -1)).toBe(2);
    expect(stepMatch(0, 0, 1)).toBe(0);
  });

  it("uses Up, Down and Enter; Left and Right still turn pages", () => {
    expect(matchKey({ key: "ArrowDown" })).toBe(1);
    expect(matchKey({ key: "ArrowUp" })).toBe(-1);
    expect(matchKey({ key: "Enter" })).toBe(1);
    expect(matchKey({ key: "Enter", shiftKey: true })).toBe(-1);
    expect(matchKey({ key: "F3", shiftKey: true })).toBe(-1);
    expect(matchKey({ key: "ArrowRight" })).toBeNull();
    expect(matchKey({ key: "ArrowLeft" })).toBeNull();
    expect(matchKey({ key: "ArrowDown", ctrlKey: true })).toBeNull();
  });

  it("starts at the first match from the hit's offset", () => {
    expect(firstMatchFrom([5, 40, 90], 30)).toBe(1);
    expect(firstMatchFrom([5, 40, 90], 0)).toBe(0);
    expect(firstMatchFrom([5, 40, 90], 200)).toBe(2);
    expect(firstMatchFrom([], 10)).toBe(0);
  });
});

describe("the find bar", () => {
  it("counts, or says the words couldn't be marked", () => {
    expect(findSummary({ status: "searching", count: 0, current: 0 })).toMatch(/Finding/);
    expect(findSummary({ status: "done", count: 5, current: 1 })).toBe("2 of 5");
    expect(findSummary({ status: "done", count: 0, current: 0 })).toBe(NOT_FOUND);
    expect(findSummary({ status: "failed", count: 0, current: 0 })).toBe(NOT_FOUND);
  });

  it("places marks as fractions of the page, so they scale with it", () => {
    expect(rectStyle([0.1, 0.2, 0.35, 0.25])).toEqual({ left: "10.000%", top: "20.000%", width: "25.000%", height: "5.000%" });
    expect(rectStyle([-1, 0.5, 2, 0.4])).toEqual({ left: "0.000%", top: "50.000%", width: "100.000%", height: "0.000%" });
  });
});

describe("terms", () => {
  it("are cleaned and capped like the helper's", () => {
    expect(cleanTerms(["  special   attack ", "Grapple", "grapple", "", "  "])).toEqual(["special attack", "Grapple"]);
    const many = Array.from({ length: 40 }, (_, i) => `t${i}`);
    expect(cleanTerms(many)).toHaveLength(MAX_TERMS);
    expect(Array.from(cleanTerms(["é".repeat(300)])[0])).toHaveLength(MAX_TERM_CHARS);
  });

  it("are whole words when made of words", () => {
    expect(wholeWords("grapple")).toBe(true);
    expect(wholeWords("half-orc")).toBe(true);
    expect(wholeWords("Größe")).toBe(true);
    expect(wholeWords("a")).toBe(false);
    expect(wholeWords("+2")).toBe(false);
  });

  it("are found in document order, a part of a word only when no whole word is", () => {
    const doc = chapter();
    const nodes = textNodes(doc);
    const text = nodes.map((n) => n.nodeValue).join("");
    // A stand-in for foliate's matcher: case-insensitive, whole words or anywhere.
    const calls: [string, boolean][] = [];
    const search = (term: string, whole: boolean) => {
      calls.push([term, whole]);
      const re = new RegExp(whole ? `\\b${term}\\b` : term, "gi");
      const out: Range[] = [];
      for (const m of text.matchAll(re)) {
        const a = pointAtOffset(doc, m.index!)!;
        const b = pointAtOffset(doc, m.index! + m[0].length)!;
        const r = doc.createRange();
        r.setStart(a.node, a.offset);
        r.setEnd(b.node, b.offset);
        out.push(r);
      }
      return out;
    };
    const ranges = collectMatches(["skylight", "rain", "RAIN", "dru"], search);
    const starts = ranges.map((r) => offsetOf(doc, r.startContainer, r.startOffset));
    expect(starts).toEqual([...starts].sort((a, b) => a - b));
    expect(ranges.map((r) => r.toString().toLowerCase())).toEqual(["rain", "skylight", "rain"]);
    // "dru" is too short for the fallback: whole words only, so nothing.
    expect(calls.filter(([t]) => t === "dru")).toEqual([["dru", true]]);
    // "drum" (four characters) falls back to anywhere and finds "drummed".
    const drum = collectMatches(["drum"], search);
    expect(drum.map((r) => r.toString())).toEqual(["drum"]);
  });
});

describe("the book's other matching pages", () => {
  const hash = "b3:" + "a".repeat(64);
  const other = "b3:" + "b".repeat(64);
  const p = (h: string, page: number) => ({
    citation: { hash: h, page, label: null, cite: `${h}#p=${page}` },
    at: { page },
    heading: null,
    snippet: `page ${page}`,
    highlights: [] as [number, number][],
    matches: 1,
    path: null,
    fileType: "PDF",
    onlineOnly: false,
    copies: 1,
  });

  it("are the pages of the same file, in page order, each once", () => {
    const results = {
      state: "results" as const,
      query: "grapple",
      books: [{ itemUid: "itm_1", title: "Core", place: [], onlineOnly: false, matchedPages: 4, morePages: false, pages: [p(hash, 9), p(other, 2), p(hash, 3), p(hash, 9)] }],
      moreBooks: false,
      corrections: [],
      searched: 2,
      indexing: null,
    };
    const pages = hitPagesFrom(results, hash, () => ["grapple"]);
    expect(pages.map((x) => x.at)).toEqual([{ page: 3 }, { page: 9 }]);
    expect(pages[0].highlight).toEqual(["grapple"]);
    expect(hitPagesFrom({ state: "off" }, hash, () => [])).toEqual([]);
  });

  it("are stepped through from the page on screen, without going round", () => {
    expect(nextHitPage([3, 9, 12], 3, 1)).toBe(9);
    expect(nextHitPage([3, 9, 12], 5, 1)).toBe(9);
    expect(nextHitPage([3, 9, 12], 12, 1)).toBeNull();
    expect(nextHitPage([3, 9, 12], 9, -1)).toBe(3);
    expect(nextHitPage([3, 9, 12], 3, -1)).toBeNull();
    expect(hitPagesSummary(1, 3)).toBe("Page 2 of 3 with matches");
    expect(hitPagesSummary(-1, 3)).toBe("3 pages with matches");
    expect(hitPagesSummary(0, 2, "chapter")).toBe("Chapter 1 of 2 with matches");
    expect(hitPagesSummary(-1, 2, "chapter")).toBe("2 chapters with matches");
  });

  it("group an EPUB's matching sections by chapter, the first place of each", () => {
    const at = (spine: number, offset: number) => ({ at: { spine, offset }, highlight: ["x"] });
    const chapters = hitChapters([at(4, 900), at(1, 20), at(4, 100), { at: { page: 2 }, highlight: [] }]);
    expect(chapters.map((c) => [c.spine, "spine" in c.page.at ? c.page.at.offset : -1])).toEqual([
      [1, 20],
      [4, 100],
    ]);
    expect(hitChapters(undefined)).toEqual([]);
  });
});
