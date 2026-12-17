import { describe, expect, it } from "vitest";
import type { LibrarySettings } from "../../api";
import { folderEntries, folderTree, keptFolderOf } from "./LibraryFolders";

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

describe("folders left as they are", () => {
  const settings = (organize: boolean, keptFolders: string[]) => ({ organize, keptFolders }) as LibrarySettings;
  const labels = (s?: LibrarySettings, folder = "Maps") =>
    folderEntries(folder, false, s).flatMap((e) => (typeof e === "object" && "label" in e ? [e.label] : []));

  it("finds the kept folder around a folder, whole names only", () => {
    expect(keptFolderOf("Maps/Forest", ["maps"])).toBe("maps");
    expect(keptFolderOf("Mapsx", ["Maps"])).toBeUndefined();
  });

  it("offers to leave a folder as it is, or to organize it again", () => {
    expect(labels(settings(true, []))).toContain("Leave this folder as it is");
    expect(labels(settings(true, ["Maps"]))).toContain("Organize this folder again");
    expect(labels(settings(true, ["Maps"]), "Maps/Forest")).toContain("Left as it is (in Maps)");
  });

  it("offers nothing when the library isn't organized", () => {
    expect(labels(settings(false, []))).not.toContain("Leave this folder as it is");
    expect(labels(undefined)).not.toContain("Leave this folder as it is");
  });
});
