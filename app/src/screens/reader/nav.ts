// Page navigation for the comic and PDF readers: which pages show together, in which order, and
// what a key, a click or the wheel does. Pure functions, so the rules are easy to test.

/** single = one page at a time; spread = two side by side (the cover alone); vertical = one long strip (webtoon). */
export type Layout = "single" | "spread" | "vertical";
/** width = the page fills the width (scroll down it); page = the whole page fits the window. */
export type Fit = "width" | "page";

/**
 * The views of a book: groups of page indices shown together. In a spread the cover (page 0) is
 * alone, then pages pair up (1–2, 3–4, …); a wide page (a double-page scan) is always alone and
 * pairing starts again after it; a last page without a partner is alone.
 */
export function views(pages: number, layout: Layout, wide: (page: number) => boolean = () => false): number[][] {
  const out: number[][] = [];
  if (pages <= 0) return out;
  if (layout !== "spread") {
    for (let i = 0; i < pages; i++) out.push([i]);
    return out;
  }
  out.push([0]);
  let i = 1;
  while (i < pages) {
    if (wide(i) || i + 1 >= pages || wide(i + 1)) {
      out.push([i]);
      i += 1;
    } else {
      out.push([i, i + 1]);
      i += 2;
    }
  }
  return out;
}

/** The index of the view that shows `page` (clamped into the book). */
export function viewOf(list: number[][], page: number): number {
  if (!list.length) return 0;
  const p = Math.max(0, Math.min(page, list[list.length - 1][list[list.length - 1].length - 1]));
  const at = list.findIndex((v) => v.includes(p));
  return at < 0 ? 0 : at;
}

/** Pages of a view in the order they are laid out from left to right. */
export function displayOrder(view: number[], rtl: boolean): number[] {
  return rtl ? [...view].reverse() : view;
}

export type Move = "next" | "prev" | "first" | "last";

/** Move from view `at` (of `count`), staying inside the book. */
export function step(at: number, move: Move, count: number): number {
  if (count <= 0) return 0;
  switch (move) {
    case "next":
      return Math.min(count - 1, at + 1);
    case "prev":
      return Math.max(0, at - 1);
    case "first":
      return 0;
    case "last":
      return count - 1;
  }
}

/**
 * What a key does. Left and right follow the reading direction (in a right-to-left book the left
 * arrow goes forward). In the vertical strip the up and down arrows scroll instead.
 */
export function keyMove(key: string, opts: { rtl: boolean; layout: Layout; shift?: boolean }): Move | null {
  const { rtl, layout, shift } = opts;
  switch (key) {
    case "ArrowRight":
      return rtl ? "prev" : "next";
    case "ArrowLeft":
      return rtl ? "next" : "prev";
    case "ArrowDown":
      return layout === "vertical" ? null : "next";
    case "ArrowUp":
      return layout === "vertical" ? null : "prev";
    case "PageDown":
      return "next";
    case "PageUp":
      return "prev";
    case " ":
      return shift ? "prev" : "next";
    case "Home":
      return "first";
    case "End":
      return "last";
    default:
      return null;
  }
}

/** A click at `x` of a `width`-wide page area: the outer thirds turn the page, the middle shows the controls. */
export function clickZone(x: number, width: number, rtl: boolean): Move | "controls" {
  if (width <= 0) return "controls";
  const third = width / 3;
  if (x < third) return rtl ? "next" : "prev";
  if (x > width - third) return rtl ? "prev" : "next";
  return "controls";
}

/** Whether view `at` shows the book's last page. */
export function isLast(list: number[][], at: number): boolean {
  return list.length > 0 && at >= list.length - 1;
}

/** Progress to remember at view `at`: the first page shown (the position), and how far that is. */
export function progressAt(list: number[][], at: number, pages: number) {
  const view = list[Math.max(0, Math.min(at, list.length - 1))] ?? [0];
  const lastShown = view[view.length - 1];
  return {
    page: view[0],
    fraction: pages > 0 ? (lastShown + 1) / pages : 0,
    finished: isLast(list, at),
  };
}

/** The page a stored position names (a page index as text), or 0. */
export function pageFromPosition(position: string | null | undefined, pages: number): number {
  const n = Number.parseInt(position ?? "", 10);
  if (!Number.isFinite(n) || n < 0) return 0;
  return Math.min(n, Math.max(0, pages - 1));
}

/** Device pixels to ask a PDF page for: rounded up to a step (so sizes share the cache), at most 4096. */
export function renderWidth(cssWidth: number, dpr: number, stepPx = 128): number {
  const px = Math.max(1, cssWidth) * Math.max(1, dpr || 1);
  return Math.min(4096, Math.max(stepPx, Math.ceil(px / stepPx) * stepPx));
}

/** Zoom levels for + and −. */
export const ZOOMS = [1, 1.25, 1.5, 2, 2.5, 3, 4];

export function zoomStep(zoom: number, dir: 1 | -1): number {
  if (dir > 0) return ZOOMS.find((z) => z > zoom + 0.001) ?? ZOOMS[ZOOMS.length - 1];
  return [...ZOOMS].reverse().find((z) => z < zoom - 0.001) ?? ZOOMS[0];
}
