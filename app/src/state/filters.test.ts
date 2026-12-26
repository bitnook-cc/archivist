import { afterEach, describe, expect, it } from "vitest";
import { queryForView } from "../screens/library/useItemList";
import { useUI, type ActiveFilter } from "./store";

const horror: ActiveFilter = { key: "t:1", label: "Horror", facet: "genre", facetLabel: "Genre" };
const crime: ActiveFilter = { key: "t:2", label: "Crime", facet: "genre", facetLabel: "Genre" };
const nineties: ActiveFilter = { key: "d:1990", label: "1990s", facet: "decade", facetLabel: "Decade" };

afterEach(() => useUI.setState({ filters: [], view: { kind: "list", list: "all" } }));

describe("tag filters", () => {
  it("toggles, removes and clears", () => {
    const s = useUI.getState();
    s.toggleFilter(horror);
    s.toggleFilter(nineties);
    expect(useUI.getState().filters.map((f) => f.key)).toEqual(["t:1", "d:1990"]);
    s.toggleFilter(horror);
    expect(useUI.getState().filters.map((f) => f.key)).toEqual(["d:1990"]);
    s.toggleFilter(crime);
    s.removeFilter("d:1990");
    expect(useUI.getState().filters).toEqual([crime]);
    s.clearFilters();
    expect(useUI.getState().filters).toEqual([]);
  });

  it("clears when the view changes, and leaves History for All items", () => {
    const s = useUI.getState();
    s.go({ kind: "list", list: "review" });
    s.toggleFilter(horror);
    expect(useUI.getState().view).toEqual({ kind: "list", list: "review" });
    s.go({ kind: "node", path: [4] });
    expect(useUI.getState().filters).toEqual([]);
    s.go({ kind: "history" });
    s.toggleFilter(crime);
    expect(useUI.getState().view).toEqual({ kind: "list", list: "all" });
    expect(useUI.getState().filters).toEqual([crime]);
  });

  it("puts the filters into the item query", () => {
    expect(queryForView({ kind: "list", list: "unsorted" }, " saga ", [horror, nineties])).toEqual({ list: "unsorted", search: "saga", tags: ["t:1", "d:1990"] });
    expect(queryForView({ kind: "node", path: [3] }, "", [])).toEqual({ place: [3], search: undefined });
  });
});
