import { describe, expect, it } from "vitest";
import { askLabel, resultText, whoIsAsked } from "./lookups";

const r = { items: 34, answered: 21, touched: 21, failed: 3, reused: 0, asked: 34, askedLookups: [], notAllowed: [], failures: [] };

describe("look-up copy", () => {
  it("names who is asked", () => {
    expect(whoIsAsked([{ name: "Open Library" }])).toBe("Open Library");
    expect(whoIsAsked([{ name: "Open Library" }, { name: "Your AI model" }])).toBe("Open Library and your AI model");
    expect(whoIsAsked([{ name: "a" }, { name: "b" }, { name: "c" }])).toBe("3 look-ups");
    expect(askLabel([{ name: "Open Library" }], 34)).toBe("Ask Open Library about 34 items");
    expect(askLabel([{ name: "Your AI model" }], 1, true)).toBe("Ask your AI model about this item");
  });
  it("says how a run went", () => {
    expect(resultText(r)).toBe("Found suggestions for 21 of 34 items. 3 couldn’t be checked.");
    // A repeat run: the answers come from earlier runs and change nothing, but still count.
    expect(resultText({ ...r, touched: 0, failed: 0, reused: 21 })).toBe("Found suggestions for 21 of 34 items.");
    expect(resultText({ ...r, answered: 0, touched: 0, failed: 0 })).toBe("Nothing found for these 34 items.");
    expect(resultText({ ...r, items: 0, answered: 0, touched: 0, failed: 0 }, true)).toBe("Stopped. There was nothing to ask about.");
  });
});
