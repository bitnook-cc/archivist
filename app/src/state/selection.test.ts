import { describe, expect, it } from "vitest";
import { useUI } from "./store";

describe("selecting several items", () => {
  const order = ["a", "b", "c", "d", "e"];

  it("Ctrl/⌘-click adds and removes, a plain click selects one again", () => {
    const s = useUI.getState();
    s.select("b");
    s.pickToggle("d");
    expect(useUI.getState().selection).toEqual(["b", "d"]);
    expect(useUI.getState().selectedUid).toBe("d");
    s.pickToggle("b");
    expect(useUI.getState().selection).toEqual([]);
    expect(useUI.getState().selectedUid).toBe("d");
    s.pickToggle("a");
    s.select("c");
    expect(useUI.getState().selection).toEqual([]);
    expect(useUI.getState().selectedUid).toBe("c");
  });

  it("Shift-click selects a range from the last click, either way", () => {
    const s = useUI.getState();
    s.select("b");
    s.pickRange("d", order);
    expect(useUI.getState().selection).toEqual(["b", "c", "d"]);
    s.pickRange("a", order);
    expect(useUI.getState().selection).toEqual(["a", "b"]);
    expect(useUI.getState().selectedUid).toBe("a");
  });

  it("Ctrl/⌘+A selects everything listed; changing the view clears it", () => {
    const s = useUI.getState();
    s.select(null);
    s.selectAll(order);
    expect(useUI.getState().selection).toEqual(order);
    expect(useUI.getState().selectedUid).toBe("a");
    s.go({ kind: "list", list: "all" });
    expect(useUI.getState().selection).toEqual([]);
  });
});
