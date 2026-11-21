import { describe, expect, it } from "vitest";
import { clickZone, displayOrder, isLast, keyMove, pageFromPosition, progressAt, renderWidth, step, viewOf, views, zoomStep } from "./nav";

describe("spreads", () => {
  it("show the cover alone, then pairs", () => {
    expect(views(6, "spread")).toEqual([[0], [1, 2], [3, 4], [5]]);
    expect(views(5, "spread")).toEqual([[0], [1, 2], [3, 4]]);
    expect(views(1, "spread")).toEqual([[0]]);
    expect(views(2, "spread")).toEqual([[0], [1]]);
    expect(views(0, "spread")).toEqual([]);
  });

  it("keep a wide page alone and pair again after it", () => {
    const wide = (p: number) => p === 2;
    expect(views(7, "spread", wide)).toEqual([[0], [1], [2], [3, 4], [5, 6]]);
  });

  it("are single pages in the other layouts", () => {
    expect(views(3, "single")).toEqual([[0], [1], [2]]);
    expect(views(3, "vertical")).toEqual([[0], [1], [2]]);
  });

  it("are laid out right to left for manga", () => {
    expect(displayOrder([1, 2], false)).toEqual([1, 2]);
    expect(displayOrder([1, 2], true)).toEqual([2, 1]);
    expect(displayOrder([0], true)).toEqual([0]);
  });

  it("find the view of a page", () => {
    const list = views(6, "spread");
    expect(viewOf(list, 0)).toBe(0);
    expect(viewOf(list, 2)).toBe(1);
    expect(viewOf(list, 3)).toBe(2);
    expect(viewOf(list, 99)).toBe(3);
    expect(viewOf(list, -4)).toBe(0);
    expect(viewOf([], 3)).toBe(0);
  });
});

describe("moving", () => {
  it("stays inside the book", () => {
    expect(step(0, "prev", 5)).toBe(0);
    expect(step(4, "next", 5)).toBe(4);
    expect(step(2, "next", 5)).toBe(3);
    expect(step(2, "first", 5)).toBe(0);
    expect(step(2, "last", 5)).toBe(4);
    expect(step(0, "next", 0)).toBe(0);
  });

  it("follows the reading direction with the arrow keys", () => {
    const ltr = { rtl: false, layout: "single" as const };
    const rtl = { rtl: true, layout: "single" as const };
    expect(keyMove("ArrowRight", ltr)).toBe("next");
    expect(keyMove("ArrowLeft", ltr)).toBe("prev");
    expect(keyMove("ArrowRight", rtl)).toBe("prev");
    expect(keyMove("ArrowLeft", rtl)).toBe("next");
    // Page keys and space always go forward / back.
    expect(keyMove("PageDown", rtl)).toBe("next");
    expect(keyMove(" ", rtl)).toBe("next");
    expect(keyMove(" ", { ...ltr, shift: true })).toBe("prev");
    expect(keyMove("PageUp", ltr)).toBe("prev");
    expect(keyMove("Home", ltr)).toBe("first");
    expect(keyMove("End", ltr)).toBe("last");
    expect(keyMove("a", ltr)).toBeNull();
    // The strip scrolls with up and down.
    expect(keyMove("ArrowDown", { rtl: false, layout: "vertical" })).toBeNull();
    expect(keyMove("ArrowDown", ltr)).toBe("next");
  });

  it("turns pages with clicks on the outer thirds", () => {
    expect(clickZone(10, 900, false)).toBe("prev");
    expect(clickZone(890, 900, false)).toBe("next");
    expect(clickZone(450, 900, false)).toBe("controls");
    expect(clickZone(10, 900, true)).toBe("next");
    expect(clickZone(890, 900, true)).toBe("prev");
    expect(clickZone(5, 0, false)).toBe("controls");
  });
});

describe("the end of the book", () => {
  it("is the view with the last page", () => {
    const list = views(6, "spread");
    expect(isLast(list, 2)).toBe(false);
    expect(isLast(list, 3)).toBe(true);
    // An even count ends on a pair.
    const five = views(5, "spread");
    expect(isLast(five, 2)).toBe(true);
    expect(five[2]).toEqual([3, 4]);
    expect(isLast([], 0)).toBe(false);
  });

  it("gives the position and progress to remember", () => {
    const list = views(5, "spread");
    expect(progressAt(list, 0, 5)).toEqual({ page: 0, fraction: 0.2, finished: false });
    expect(progressAt(list, 1, 5)).toEqual({ page: 1, fraction: 0.6, finished: false });
    expect(progressAt(list, 2, 5)).toEqual({ page: 3, fraction: 1, finished: true });
    const single = views(3, "single");
    expect(progressAt(single, 2, 3).finished).toBe(true);
    expect(progressAt(single, 1, 3).finished).toBe(false);
  });

  it("reads stored positions", () => {
    expect(pageFromPosition("7", 10)).toBe(7);
    expect(pageFromPosition("70", 10)).toBe(9);
    expect(pageFromPosition(null, 10)).toBe(0);
    expect(pageFromPosition("epubcfi(/6/4)", 10)).toBe(0);
    expect(pageFromPosition("-3", 10)).toBe(0);
  });
});

describe("sizes", () => {
  it("ask PDF pages in device pixels, in steps", () => {
    expect(renderWidth(800, 1)).toBe(896);
    expect(renderWidth(800, 2)).toBe(1664);
    expect(renderWidth(10, 1)).toBe(128);
    expect(renderWidth(5000, 2)).toBe(4096);
    expect(renderWidth(640, 0)).toBe(640);
  });

  it("zoom in and out in steps", () => {
    expect(zoomStep(1, 1)).toBe(1.25);
    expect(zoomStep(1.25, -1)).toBe(1);
    expect(zoomStep(1, -1)).toBe(1);
    expect(zoomStep(4, 1)).toBe(4);
    expect(zoomStep(1.7, 1)).toBe(2);
  });
});
