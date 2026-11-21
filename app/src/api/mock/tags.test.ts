import { describe, expect, it } from "vitest";
import { emptyLibrary, type MItem, type MLibrary } from "./data";
import { facetCounts, matchesTags } from "./tags";

function lib(): MLibrary {
  const l = emptyLibrary("comics");
  l.facets = [
    { id: "genre", label: "Genre" },
    { id: "writer", label: "Writer" },
  ];
  const node = (id: number, type: string, name: string) => l.nodes.set(id, { id, type, name, parentId: null, status: "confirmed" });
  node(1, "genre", "Horror");
  node(2, "genre", "Crime");
  node(3, "writer", "Ed Brubaker");
  const item = (uid: string, tags: number[], year: string, removed: number[] = []): MItem => ({
    uid, title: uid, status: "filed", leaf: null, fields: { year }, files: [], signals: [], tags: [],
    itags: [...tags.map((id) => ({ id, source: "comicinfo" })), ...removed.map((id) => ({ id, source: "comicinfo", removed: true }))],
    duplicate: false, missing: false, placed: true, proposal: null, added: 0,
  });
  l.items = [item("a", [1], "1994"), item("b", [2, 3], "2004"), item("c", [1, 3], "2008"), item("d", [], "1999", [2])];
  return l;
}

describe("mock tag filters", () => {
  it("ORs values of one group and ANDs groups", () => {
    const l = lib();
    const pick = (keys: string[]) => l.items.filter((i) => matchesTags(l, i, keys)).map((i) => i.uid);
    expect(pick(["t:1", "t:2"])).toEqual(["a", "b", "c"]);
    expect(pick(["t:1", "t:3"])).toEqual(["c"]);
    expect(pick(["t:2", "d:1990"])).toEqual([]); // d's Crime was removed by the user
    expect(pick(["d:2000"])).toEqual(["b", "c"]);
  });

  it("counts each group without its own filters", () => {
    const l = lib();
    const counts = facetCounts(l, l.items, ["t:1"]);
    const genre = counts.find((g) => g.id === "genre")!;
    // Crime still shows (choosing it would widen the list), with its own count.
    expect(genre.values.map((v) => [v.name, v.count])).toEqual([["Horror", 2], ["Crime", 1]]);
    const writer = counts.find((g) => g.id === "writer")!;
    expect(writer.values).toEqual([{ key: "t:3", name: "Ed Brubaker", count: 1 }]);
    const decade = counts.find((g) => g.id === "decade")!;
    expect(decade.values.map((v) => v.name)).toEqual(["2000s", "1990s"]);
  });
});
