import { describe, expect, it } from "vitest";
import { buildTtrpg } from "./data";
import { mockSearchInside } from "./search";

describe("the mock's Inside books", () => {
  const lib = buildTtrpg(false);
  const run = (text: string, over = {}) => mockSearchInside({ items: lib.items, placeOf: () => ["D&D", "5e"], query: { text, ...over } });

  it("finds pages grouped by book, best 3 each, with marked words", () => {
    const r = run("grapple");
    if (r.state !== "results") throw new Error("off");
    expect(r.books.length).toBeGreaterThan(3);
    for (const b of r.books) {
      expect(b.pages.length).toBeLessThanOrEqual(3);
      for (const p of b.pages) {
        expect(p.highlights.length).toBeGreaterThan(0);
        const [s, e] = p.highlights[0];
        expect(Array.from(p.snippet).slice(s, e).join("").toLowerCase()).toMatch(/^grappl/);
      }
    }
    expect(r.books.some((b) => b.pages.some((p) => p.citation.label))).toBe(true);
    const more = run("grapple", { itemUid: r.books[0].itemUid, pagesPerBook: 500 });
    if (more.state === "results") expect(more.books[0].pages.length).toBe(r.books[0].matchedPages);
  });

  it("corrects a typo and finds nothing for nonsense", () => {
    const typo = run("grappel");
    if (typo.state !== "results") throw new Error("off");
    expect(typo.corrections).toEqual([{ from: "grappel", to: "grapple" }]);
    expect(typo.books.length).toBeGreaterThan(0);
    const none = run("xyz");
    if (none.state === "results") expect(none.books).toEqual([]);
  });
});
