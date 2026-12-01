// The reader's own find (Ctrl+F): a PDF is searched page by page by its helper, whether or not the
// book was indexed; the reader goes to the first match from where it is and moves between them.
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type FindPages, type PageFind, type ReaderBook } from "../../api";
import { TooltipProvider } from "../../ui";
import { addPlaces, bookFindMessage, bookMatch, bookMatchText, firstFrom, type BookFind } from "./find";
import { PagedReader } from "./PagedReader";

const book: ReaderBook = {
  token: "0123456789abcdef0123456789abcdef",
  uid: "itm_1",
  kind: "pdf",
  title: "Rules.pdf",
  pages: 8,
  sizes: Array.from({ length: 8 }, (): [number, number] => [595, 842]),
  position: "2",
  reading: "reading",
  rtl: false,
  path: "Rules.pdf",
  lookup: false,
};

const one: PageFind = { matches: [{ term: 0, rects: [[0.1, 0.2, 0.3, 0.22]] }], truncated: false };
const two: PageFind = { matches: [{ term: 0, rects: [[0.1, 0.2, 0.3, 0.22]] }, { term: 0, rects: [[0.1, 0.5, 0.3, 0.52]] }], truncated: false };

/** The words are on pages 1, 4 and 6 (twice on 6); the helper answers three pages at a time. */
function backend(pages = [1, 4, 6]) {
  const readerFindPages = vi.fn(async (_t: string, _terms: string[], from: number, until = 8): Promise<FindPages> => {
    const end = Math.min(until, from + 3);
    return { found: pages.filter((p) => p >= from && p < end).map((page) => ({ page, matches: page === 6 ? 2 : 1 })), next: end < until ? end : null, pages: 8 };
  });
  const readerFind = vi.fn(async (_t: string, page: number) => (!pages.includes(page) ? { matches: [], truncated: false } : page === 6 ? two : one));
  setBackend({
    readerFind,
    readerFindPages,
    readerPageUrl: (_b: ReaderBook, p: number) => `data:image/png;base64,${p}`,
    readerSetRtl: vi.fn(async () => undefined),
    readerOutline: vi.fn(async () => []),
  } as unknown as Backend);
  return { readerFind, readerFindPages };
}

const wrap = (children: ReactNode) => <TooltipProvider>{children}</TooltipProvider>;
const sizes = { clientWidth: 1000, clientHeight: 800 };
beforeAll(() => {
  for (const [k, v] of Object.entries(sizes)) Object.defineProperty(HTMLElement.prototype, k, { configurable: true, get: () => v });
  for (const k of ["scrollTo", "scrollBy", "scrollIntoView"]) Object.defineProperty(Element.prototype, k, { configurable: true, value: () => undefined });
  const store = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
    clear: () => store.clear(),
  });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
});
afterAll(() => {
  for (const k of Object.keys(sizes)) delete (HTMLElement.prototype as unknown as Record<string, unknown>)[k];
  vi.unstubAllGlobals();
});
afterEach(() => {
  cleanup();
  localStorage.clear();
});

const open = () => render(wrap(<PagedReader book={book} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
const field = () => screen.getByRole("searchbox", { name: "Find in this book" }) as HTMLInputElement;

describe("finding words in a PDF", () => {
  it("searches the whole book from Ctrl+F, from the page on screen round, with one count for it all", async () => {
    localStorage.setItem("archivist.reader.pdf", JSON.stringify({ layout: "single", fit: "page" }));
    const { readerFind, readerFindPages } = backend();
    open();
    expect(screen.getAllByText("3 / 8").length).toBeGreaterThan(0);
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    fireEvent.change(field(), { target: { value: "  dragon  " } });
    fireEvent.keyDown(field(), { key: "Enter" });
    // From page 3 (index 2) to the end, then from the start up to it.
    expect(readerFindPages).toHaveBeenCalledWith(book.token, ["dragon"], 2, 8);
    // Page 5 (index 4), the first with the word after page 3, shows as soon as it is found.
    await waitFor(() => expect(screen.getAllByText("5 / 8").length).toBeGreaterThan(0));
    await waitFor(() => expect(readerFindPages).toHaveBeenCalledWith(book.token, ["dragon"], 0, 2));
    await waitFor(() => expect(readerFind).toHaveBeenCalledWith(book.token, 4, ["dragon"]));
    // One count for the book: page 2 has one match before it.
    await waitFor(() => expect(screen.getByText("2 of 4")).toBeTruthy());
    expect(screen.queryByText(/with matches/)).toBeNull();
    // Enter: on through the matches, round from the end to the start.
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(screen.getByText("3 of 4")).toBeTruthy());
    expect(screen.getAllByText("7 / 8").length).toBeGreaterThan(0);
    fireEvent.keyDown(field(), { key: "Enter" });
    expect(screen.getByText("4 of 4")).toBeTruthy();
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(screen.getByText("1 of 4")).toBeTruthy());
    expect(screen.getAllByText("2 / 8").length).toBeGreaterThan(0);
    fireEvent.keyDown(field(), { key: "Enter", shiftKey: true });
    await waitFor(() => expect(screen.getByText("4 of 4")).toBeTruthy());
    // Esc closes the find, not the reader.
    fireEvent.keyDown(field(), { key: "Escape" });
    expect(screen.queryByRole("searchbox")).toBeNull();
    expect(document.querySelectorAll(".reader__hit")).toHaveLength(0);
  });

  it("says when the words are nowhere in the book", async () => {
    backend([]);
    open();
    fireEvent.keyDown(window, { key: "f", metaKey: true });
    fireEvent.change(field(), { target: { value: "xyzzy" } });
    fireEvent.keyDown(field(), { key: "Enter" });
    await waitFor(() => expect(screen.getByText(/Not found in this book/)).toBeTruthy());
    expect(screen.getAllByText("3 / 8").length).toBeGreaterThan(0);
  });
});

describe("the book's search, in words", () => {
  const f = (over: Partial<BookFind>): BookFind => ({ terms: ["a"], pages: [], done: 0, total: 10, searching: false, failed: false, ...over });
  it("tells how it is going", () => {
    expect(bookFindMessage(null, "page")).toBeNull();
    expect(bookFindMessage(f({ searching: true, done: 3 }), "page")).toBe("Searching page 4 of 10…");
    expect(bookFindMessage(f({ searching: true, done: 2 }), "chapter")).toBe("Searching chapter 3 of 10…");
    expect(bookFindMessage(f({}), "chapter")).toBe("Not found in this book.");
    expect(bookFindMessage(f({ failed: true }), "page")).toBe("Couldn’t search this book.");
    expect(bookFindMessage(f({ pages: [{ at: { page: 1 }, highlight: ["a"] }] }), "page")).toBeNull();
  });
  it("counts the matches of the whole book, in reading order", () => {
    const places = addPlaces([{ at: { page: 7 }, highlight: ["a"], matches: 3 }], [{ at: { page: 2 }, highlight: ["a"], matches: 2 }]);
    expect(places.map((p) => ("page" in p.at ? p.at.page : -1))).toEqual([2, 7]);
    expect(bookMatchText(bookMatch(places, 7, 1))).toBe("4 of 5");
    expect(bookMatchText(bookMatch(places, 2, 0))).toBe("1 of 5");
    expect(bookMatchText(bookMatch(places, 3, 0))).toBe("5 matches");
    expect(bookMatchText(bookMatch([], null, 0))).toBeNull();
  });
  it("starts from where the reader is, else from the start", () => {
    const pages = [1, 5].map((page) => ({ at: { page }, highlight: ["a"] }));
    expect(firstFrom(pages, 3)?.at).toEqual({ page: 5 });
    expect(firstFrom(pages, 6)?.at).toEqual({ page: 1 });
  });
});
