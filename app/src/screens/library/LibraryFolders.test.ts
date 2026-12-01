import { describe, expect, it } from "vitest";
import { folderTree } from "./LibraryFolders";

describe("folderTree", () => {
  it("nests folders by path and sorts them by name, numbers in order", () => {
    const tree = folderTree([
      { path: "D&D/5e", items: 2 },
      { path: "Mork_Borg", items: 1 },
      { path: "D&D", items: 3 },
      { path: "D&D/3.5", items: 1 },
      { path: "Issues/Issue 10", items: 1 },
      { path: "Issues", items: 2 },
      { path: "Issues/Issue 9", items: 1 },
    ]);
    expect(tree.map((n) => n.name)).toEqual(["D&D", "Issues", "Mork_Borg"]);
    expect(tree[0].children.map((n) => n.path)).toEqual(["D&D/3.5", "D&D/5e"]);
    expect(tree[1].children.map((n) => n.name)).toEqual(["Issue 9", "Issue 10"]);
    expect(tree[0].items).toBe(3);
  });
});
