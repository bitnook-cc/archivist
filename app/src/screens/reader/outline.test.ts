import { describe, expect, it } from "vitest";
import { currentEntry, outlineTree } from "./outline";

const item = (title: string, depth: number, page: number | null) => ({ title, depth, page });

describe("PDF outline", () => {
  const items = [item("Intro", 0, 0), item("Combat", 0, 3), item("Grappling", 1, 5), item("Deep", 3, 6), item("Nowhere", 1, null), item("Magic", 0, 9)];

  it("nests bookmarks by depth", () => {
    const tree = outlineTree(items);
    expect(tree.map((n) => n.title)).toEqual(["Intro", "Combat", "Magic"]);
    expect(tree[1].children.map((n) => n.title)).toEqual(["Grappling", "Nowhere"]);
    expect(tree[1].children[0].children.map((n) => n.title)).toEqual(["Deep"]);
    expect(outlineTree([item("Starts deep", 2, 1), item("Top", 0, 2)]).map((n) => n.title)).toEqual(["Starts deep", "Top"]);
    expect(outlineTree([])).toEqual([]);
  });

  it("finds the entry of the page on screen", () => {
    expect(currentEntry(items, 0)).toBe(0);
    expect(currentEntry(items, 4)).toBe(1);
    expect(currentEntry(items, 5)).toBe(2);
    expect(currentEntry(items, 8)).toBe(3);
    expect(currentEntry(items, 100)).toBe(5);
    expect(currentEntry([item("Late", 0, 4)], 2)).toBeNull();
  });
});
