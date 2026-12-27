import { describe, expect, it } from "vitest";
import { useUI } from "../state/store";
import { forgetLibrary, keys, queryClient } from "./queries";
import type { LibraryInfo } from "./types";

const lib = (root: string): LibraryInfo => ({ root, name: root, kind: "comics", levels: ["publisher", "series"], tagLevels: [], template: "", organize: true, types: [], hiddenTypes: [], extensions: [], warnings: [], session: 1 });

describe("query cache per library (F4)", () => {
  it("keys every library query by its root", () => {
    expect(keys.stats("A")).not.toEqual(keys.stats("B"));
    expect(keys.items("A", { list: "all" })[1]).toBe("A");
    expect(keys.tree("B")).toEqual(["lib", "B", "tree"]);
  });

  it("drops the previous library's cache when another one opens or it closes", () => {
    queryClient.clear();
    useUI.getState().openLibrary(lib("A"));
    queryClient.setQueryData(keys.stats("A"), { all: 1 });
    queryClient.setQueryData(keys.recent, []);
    useUI.getState().openLibrary(lib("B"));
    expect(queryClient.getQueryData(keys.stats("A"))).toBeUndefined();
    expect(queryClient.getQueryData(keys.recent)).toEqual([]);
    queryClient.setQueryData(keys.stats("B"), { all: 2 });
    useUI.getState().closeLibrary();
    expect(queryClient.getQueryData(keys.stats("B"))).toBeUndefined();
  });

  it("forgets one library without touching another", () => {
    queryClient.clear();
    queryClient.setQueryData(keys.tree("A"), 1);
    queryClient.setQueryData(keys.tree("B"), 2);
    forgetLibrary("A");
    expect(queryClient.getQueryData(keys.tree("A"))).toBeUndefined();
    expect(queryClient.getQueryData(keys.tree("B"))).toBe(2);
  });
});
