import { describe, expect, it } from "vitest";
import type { ItemProposal } from "../../api/types";
import { groupProposals, reviewSummary } from "./summary";

let nextId = 1;
function proposal(over: Partial<ItemProposal>): ItemProposal {
  const id = nextId++;
  return {
    id,
    item: { uid: `itm_${id}`, title: `Item ${id}`, status: "proposed", path: [], fields: {}, thumb: null, thumbLarge: null, fileCount: 1, size: 1, duplicate: false, missing: false },
    suggestion: [
      { id: 1, type: "publisher", name: "Image", isNew: false },
      { id: 2, type: "series", name: "Saga", isNew: true },
    ],
    confidence: 0.95,
    confident: true,
    missing: null,
    signals: [],
    fileName: "x.cbz",
    teach: [],
    ...over,
  } as ItemProposal;
}

const sure = (n: number) => Array.from({ length: n }, () => proposal({}));
const noPublisher = (n: number) => Array.from({ length: n }, () => proposal({ suggestion: [], confidence: 0.3, confident: false, missing: "publisher" }));

describe("review summary", () => {
  it("says honestly how many need a publisher and accepts only the complete ones", () => {
    const s = reviewSummary([...sure(12), ...noPublisher(5)]);
    expect(s.title).toBe("Archivist sorted 17 items. 12 look right; 5 need a publisher.");
    expect(s.sure).toHaveLength(12);
    expect(s.incomplete).toHaveLength(5);
    expect(s.text).toContain("fill in the missing parts");
  });

  it("never counts a high score the core did not call sure (Fishflies without a publisher)", () => {
    const fishflies = proposal({ suggestion: [{ id: 3, type: "series", name: "Fishflies", isNew: true }], confidence: 0.99, confident: false, missing: "publisher" });
    const s = reviewSummary([...sure(16), fishflies]);
    expect(s.title).toBe("Archivist sorted 17 items. 16 look right; 1 needs a publisher.");
    expect(s.sure).not.toContain(fishflies);
  });

  it("keeps the old copy when every suggestion is complete", () => {
    expect(reviewSummary(sure(3)).title).toBe("Archivist sorted 3 items. They all look right.");
    const mixed = reviewSummary([...sure(2), proposal({ confidence: 0.6, confident: false })]);
    expect(mixed.title).toBe("Archivist sorted 3 items. 2 look right.");
    expect(mixed.text).toContain("the other 1");
  });

  it("names the kind of missing level, or says a place is needed for several", () => {
    const cat = proposal({ confident: false, confidence: 0.3, missing: "category" });
    const ed = proposal({ confident: false, confidence: 0.3, missing: "edition" });
    expect(reviewSummary([...sure(1), cat]).title).toBe("Archivist sorted 2 items. 1 looks right; 1 needs a category.");
    expect(reviewSummary([...sure(1), ed]).title).toBe("Archivist sorted 2 items. 1 looks right; 1 needs an edition.");
    expect(reviewSummary([...sure(1), cat, ...noPublisher(2)]).title).toBe("Archivist sorted 4 items. 1 looks right; 3 need a place chosen.");
  });
});

describe("review groups", () => {
  const episode = (show: string, season: string) =>
    proposal({
      suggestion: [
        { id: show.length, type: "show", name: show, isNew: false },
        { id: 100 + Number(season), type: "season", name: `Season 0${season}`, isNew: false },
      ],
    });

  it("put a show's episodes together whatever the season, the largest first", () => {
    const alone = episode("Firefly", "1");
    const { groups, single } = groupProposals([episode("Dark", "1"), alone, ...noPublisher(1), episode("The Wire", "1"), episode("The Wire", "2"), episode("The Wire", "3"), episode("Dark", "2")]);
    expect(groups.map((g) => [g.name, g.items.length])).toEqual([["The Wire", 3], ["Dark", 2]]);
    expect(single[0]).toBe(alone);
    expect(single).toHaveLength(2);
  });

  it("are the whole place elsewhere", () => {
    expect(groupProposals(sure(3)).groups[0].name).toBe("Image › Saga");
  });
});
