import { describe, expect, it } from "vitest";
import type { InsidePage } from "../../api";
import { hitKey, hitTarget, hitWords, insideQueryFor, matchesLabel, pageLabel, placeText, severalFiles, snippetParts } from "./inside";

const page = (over: Partial<InsidePage> = {}): InsidePage => ({
  citation: { hash: "b3:" + "a".repeat(64), page: 196, label: "195", cite: "b3:" + "a".repeat(64) + "#p=196" },
  at: { page: 196 },
  heading: null,
  snippet: "…a special melee attack, a grapple. If you can grapple…",
  highlights: [
    [27, 34],
    [47, 54],
  ],
  matches: 3,
  path: "D&D/5e/Player's Handbook.pdf",
  fileType: "PDF",
  onlineOnly: false,
  copies: 1,
  ...over,
});

describe("Inside books results", () => {
  it("says the printed page number when there is one, else the page counted from 1", () => {
    expect(pageLabel({ page: 196, label: "195" })).toBe("p. 195");
    expect(pageLabel({ page: 196, label: null })).toBe("page 197");
    expect(matchesLabel(1)).toBe("1 match");
    expect(matchesLabel(3)).toBe("3 matches");
    expect(placeText(["D&D", "5e", "Core Rules"])).toBe("D&D › 5e › Core Rules");
  });

  it("cuts a snippet into text and matched words, by characters (not UTF-16 units)", () => {
    const parts = snippetParts(page().snippet, page().highlights);
    expect(parts.filter((p) => p.match).map((p) => p.text)).toEqual(["grapple", "grapple"]);
    expect(parts.map((p) => p.text).join("")).toBe(page().snippet);
    // An astral character before a match counts as one, as in the core's offsets.
    expect(snippetParts("𝔸 dragon", [[2, 8]])).toEqual([
      { text: "𝔸 ", match: false },
      { text: "dragon", match: true },
    ]);
    // Out-of-range or overlapping ranges never break the text.
    expect(snippetParts("abc", [[1, 9], [0, 2]]).map((p) => p.text).join("")).toBe("abc");
  });

  it("opens a hit at its file and page, with its words once and the search it came from", () => {
    expect(hitWords(page())).toEqual(["grapple"]);
    expect(hitTarget({ itemUid: "itm_1" }, page(), "grapple")).toEqual({
      hash: "b3:" + "a".repeat(64),
      at: { page: 196 },
      highlight: ["grapple"],
      snippet: page().snippet,
      search: { text: "grapple", uid: "itm_1" },
    });
    expect(severalFiles([page(), page()])).toBe(false);
    expect(severalFiles([page(), page({ citation: { ...page().citation, hash: "b3:" + "b".repeat(64) } })])).toBe(true);
  });

  it("searches within the browser's view, tag filters and reading status", () => {
    const filters = [{ key: "f:PDF", label: "PDF", facet: "format", facetLabel: "File type" }];
    expect(insideQueryFor({ kind: "node", path: [3, 7] }, filters, "  grapple ", "reading")).toEqual({ text: "grapple", place: [3, 7], tags: ["f:PDF"], reading: "reading" });
    expect(insideQueryFor({ kind: "list", list: "all" }, [], "x", null)).toEqual({ text: "x", list: "all" });
  });

  it("moves through the hits with the arrow keys, Home and End", () => {
    expect(hitKey("ArrowDown", -1, 3)).toBe(0);
    expect(hitKey("ArrowDown", 2, 3)).toBe(2);
    expect(hitKey("ArrowUp", 0, 3)).toBe(0);
    expect(hitKey("End", 0, 3)).toBe(2);
    expect(hitKey("Home", 2, 3)).toBe(0);
    expect(hitKey("Enter", 0, 3)).toBeNull();
    expect(hitKey("ArrowDown", 0, 0)).toBeNull();
  });
});
