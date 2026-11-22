// Opening the reader at a search hit: the PDF opens at the hit's page with its words marked, the
// matches are stepped through with Up / Down, a page where they can't be found shows the snippet, and
// an online-only file offers the usual download instead of opening.
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type PageFind, type ReaderBook } from "../../api";
import { useCloud } from "../../state/cloud";
import { useReader } from "../../state/reader";
import { TooltipProvider } from "../../ui";
import { NEWER_VERSION, NOT_FOUND, type Hit } from "./find";
import { PagedReader } from "./PagedReader";
import { Reader } from "./Reader";

const book: ReaderBook = {
  token: "0123456789abcdef0123456789abcdef",
  uid: "itm_1",
  kind: "pdf",
  title: "Curse of Strahd (Handouts.pdf)",
  pages: 6,
  sizes: Array.from({ length: 6 }, (): [number, number] => [595, 842]),
  position: "1",
  reading: "reading",
  rtl: false,
  path: "D&D/Curse of Strahd/Handouts.pdf",
  lookup: true,
};

const two: PageFind = {
  matches: [
    { term: 0, rects: [[0.1, 0.2, 0.3, 0.22]] },
    { term: 1, rects: [[0.5, 0.6, 0.7, 0.62], [0.1, 0.63, 0.2, 0.65]] },
  ],
  truncated: false,
};

const wrap = (children: ReactNode) => <TooltipProvider>{children}</TooltipProvider>;

function backend(find: PageFind | Error) {
  const readerFind = vi.fn(async () => {
    if (find instanceof Error) throw find;
    return find;
  });
  setBackend({
    readerFind,
    readerPageUrl: (_b: ReaderBook, p: number) => `data:image/png;base64,${p}`,
    readerSetRtl: vi.fn(async () => undefined),
    readerOutline: vi.fn(async () => []),
  } as unknown as Backend);
  return readerFind;
}

// jsdom lays nothing out: give the stage a size, and a ResizeObserver that measures once.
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
  useReader.setState({ target: null });
  useCloud.setState({ ask: null });
});

const hit = (over: Partial<Hit> = {}): Hit => ({ at: { page: 4 }, highlight: ["map", "letter"], snippet: "…the map and the letter…", ...over });
const marks = () => Array.from(document.querySelectorAll<HTMLElement>(".reader__hit"));
const current = () => Array.from(document.querySelectorAll<HTMLElement>(".reader__hit.is-current"));

describe("a PDF opened at a search hit", () => {
  it("opens at the hit's page and marks the words the helper found there", async () => {
    const readerFind = backend(two);
    render(wrap(<PagedReader book={book} hit={hit()} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
    // Page 5 of 6 (index 4), not where the reader left off (index 1).
    expect(screen.getAllByText("5 / 6").length).toBeGreaterThan(0);
    expect(readerFind).toHaveBeenCalledWith(book.token, 4, ["map", "letter"]);
    await waitFor(() => expect(screen.getByText("1 of 2")).toBeTruthy());
    // Three rectangles (the second match spans two lines), placed as fractions of the page.
    expect(marks()).toHaveLength(3);
    expect(parseFloat(marks()[0].style.left)).toBeCloseTo(10);
    expect(parseFloat(marks()[0].style.top)).toBeCloseTo(20);
    expect(marks()[0].style.left.endsWith("%")).toBe(true);
    expect(current()).toHaveLength(1);
    expect(marks()[0].closest(".reader__page-wrap")?.getAttribute("style")).toContain("width");
  });

  it("steps through the matches with Down and Up, and turns pages with Right", async () => {
    // One page at a time (PDFs scroll down by default).
    localStorage.setItem("archivist.reader.pdf", JSON.stringify({ layout: "single", fit: "page" }));
    backend(two);
    render(wrap(<PagedReader book={book} hit={hit()} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
    await waitFor(() => expect(screen.getByText("1 of 2")).toBeTruthy());
    fireEvent.keyDown(window, { key: "ArrowDown" });
    expect(screen.getByText("2 of 2")).toBeTruthy();
    expect(current()).toHaveLength(2); // both rectangles of the second match
    fireEvent.keyDown(window, { key: "ArrowDown" });
    expect(screen.getByText("1 of 2")).toBeTruthy();
    fireEvent.keyDown(window, { key: "ArrowUp" });
    expect(screen.getByText("2 of 2")).toBeTruthy();
    // The buttons do the same.
    fireEvent.click(screen.getByRole("button", { name: /Next match/ }));
    expect(screen.getByText("1 of 2")).toBeTruthy();
    // Right turns the page: the marks belong to the hit's page only.
    fireEvent.keyDown(window, { key: "ArrowRight" });
    expect(screen.getAllByText("6 / 6").length).toBeGreaterThan(0);
    expect(marks()).toHaveLength(0);
    // Back on it, they are there again.
    fireEvent.keyDown(window, { key: "ArrowLeft" });
    expect(marks()).toHaveLength(3);
    // Hiding the bar hides the marks; Down then turns the page again.
    fireEvent.click(screen.getByRole("button", { name: /Hide/ }));
    expect(marks()).toHaveLength(0);
    fireEvent.keyDown(window, { key: "ArrowDown" });
    expect(screen.getAllByText("6 / 6").length).toBeGreaterThan(0);
  });

  it("still opens the page and shows the snippet when the words aren't found", async () => {
    backend({ matches: [], truncated: false });
    render(wrap(<PagedReader book={book} hit={hit()} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
    await waitFor(() => expect(screen.getByText(NOT_FOUND)).toBeTruthy());
    expect(screen.getByText("…the map and the letter…")).toBeTruthy();
    expect(screen.getAllByText("5 / 6").length).toBeGreaterThan(0);
    expect(marks()).toHaveLength(0);
  });

  it("shows the snippet when the search fails, too", async () => {
    backend(new Error("the page renderer stopped"));
    render(wrap(<PagedReader book={book} hit={hit()} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
    await waitFor(() => expect(screen.getByText(NOT_FOUND)).toBeTruthy());
    expect(screen.getByText("…the map and the letter…")).toBeTruthy();
  });

  it("says when a newer version of the file was opened", async () => {
    backend(two);
    render(wrap(<PagedReader book={book} hit={hit({ newerVersion: true })} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
    expect(screen.getByText(NEWER_VERSION)).toBeTruthy();
    await waitFor(() => expect(screen.getByText("1 of 2")).toBeTruthy());
  });

  it("asks nothing of the helper for a comic, and shows the snippet", async () => {
    const readerFind = backend(two);
    render(
      wrap(<PagedReader book={{ ...book, kind: "comic", sizes: [] }} hit={hit()} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />),
    );
    expect(screen.getByText(NOT_FOUND)).toBeTruthy();
    expect(readerFind).not.toHaveBeenCalled();
  });
});

describe("opening a hit by content hash", () => {
  it("opens the file of that hash at the hit, through reader_open_content", async () => {
    const readerOpenContent = vi.fn(async () => ({ state: "open" as const, book, at: { page: 2 }, newerVersion: false }));
    const readerOpen = vi.fn();
    setBackend({
      readerOpenContent,
      readerOpen,
      readerFind: vi.fn(async () => two),
      readerClose: vi.fn(async () => undefined),
      readerProgress: vi.fn(async () => ({ reading: "reading" })),
      readerPageUrl: () => "data:,",
      readerSetRtl: vi.fn(async () => undefined),
      readerOutline: vi.fn(async () => []),
    } as unknown as Backend);
    render(wrap(<Reader />));
    act(() => useReader.getState().openContent({ hash: "b3:" + "a".repeat(64), at: { page: 9 }, highlight: ["map"] }));
    await waitFor(() => expect(screen.getAllByText("3 / 6").length).toBeGreaterThan(0));
    expect(readerOpenContent).toHaveBeenCalledWith("b3:" + "a".repeat(64), { page: 9 });
    expect(readerOpen).not.toHaveBeenCalled();
    await waitFor(() => expect(screen.getByText("1 of 2")).toBeTruthy());
  });

  it("offers the usual download for an online-only file, and downloads nothing by itself", async () => {
    const cloudStart = vi.fn();
    setBackend({
      readerOpenContent: vi.fn(async () => ({ state: "online-only" as const, uid: "itm_9", title: "Tomb of Annihilation" })),
      readerClose: vi.fn(async () => undefined),
      cloudStart,
    } as unknown as Backend);
    render(wrap(<Reader />));
    act(() => useReader.getState().openContent({ hash: "b3:" + "b".repeat(64), at: { page: 0 } }));
    await waitFor(() => expect(screen.getByText("Tomb of Annihilation is online only")).toBeTruthy());
    expect(cloudStart).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: /Download/ }));
    // The reader closes and the download confirmation is asked (it shows size and place first).
    expect(useReader.getState().target).toBeNull();
    expect(useCloud.getState().ask).toEqual({ action: "download", scope: { kind: "items", uids: ["itm_9"] }, title: "Tomb of Annihilation" });
    expect(cloudStart).not.toHaveBeenCalled();
  });

  it("says why when the file is missing", async () => {
    setBackend({
      readerOpenContent: vi.fn(async () => {
        throw new Error("That file is missing. It is no longer in the library, or it can't be found.");
      }),
      readerClose: vi.fn(async () => undefined),
    } as unknown as Backend);
    render(wrap(<Reader />));
    act(() => useReader.getState().openContent({ hash: "b3:" + "c".repeat(64), at: { page: 0 } }));
    await waitFor(() => expect(screen.getByText(/That file is missing/)).toBeTruthy());
  });
});

describe("moving between the book's matching pages", () => {
  it("goes on from the last match of a page to the next matching page, and back", async () => {
    localStorage.setItem("archivist.reader.pdf", JSON.stringify({ layout: "single", fit: "page" }));
    const readerFind = backend(two);
    const pages = [
      { at: { page: 4 }, highlight: ["map", "letter"], snippet: "…the map and the letter…" },
      { at: { page: 5 }, highlight: ["letter"], snippet: "…a second letter…" },
    ];
    render(wrap(<PagedReader book={book} hit={hit({ pages })} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
    await waitFor(() => expect(screen.getByText("1 of 2")).toBeTruthy());
    expect(screen.getByText("Page 1 of 2 with matches")).toBeTruthy();
    fireEvent.keyDown(window, { key: "ArrowDown" });
    expect(screen.getByText("2 of 2")).toBeTruthy();
    // Past the last match: the next matching page, its own words searched there.
    fireEvent.keyDown(window, { key: "ArrowDown" });
    expect(screen.getAllByText("6 / 6").length).toBeGreaterThan(0);
    await waitFor(() => expect(readerFind).toHaveBeenLastCalledWith(book.token, 5, ["letter"]));
    await waitFor(() => expect(screen.getByText("1 of 2")).toBeTruthy());
    expect(screen.getByText("Page 2 of 2 with matches")).toBeTruthy();
    expect(marks()).toHaveLength(3);
    // Back up before its first match: the previous matching page, at its last match.
    fireEvent.keyDown(window, { key: "ArrowUp" });
    expect(screen.getAllByText("5 / 6").length).toBeGreaterThan(0);
    await waitFor(() => expect(screen.getByText("2 of 2")).toBeTruthy());
    // The buttons move between the pages too.
    fireEvent.click(screen.getByRole("button", { name: /Next page with matches/ }));
    expect(screen.getAllByText("6 / 6").length).toBeGreaterThan(0);
    expect((screen.getByRole("button", { name: /Next page with matches/ }) as HTMLButtonElement).disabled).toBe(true);
  });
});

describe("a hit is a look-up, not reading", () => {
  it("sends no reading progress, and asks for the book's other matching pages", async () => {
    const readerProgress = vi.fn(async () => ({ reading: "unmarked" }));
    const readerClose = vi.fn(async () => undefined);
    const hash = "b3:" + "d".repeat(64);
    const page = (n: number) => ({
      citation: { hash, page: n, label: null, cite: `${hash}#p=${n}` },
      at: { page: n },
      heading: null,
      snippet: "a map",
      highlights: [[2, 5]],
      matches: 1,
      path: "x.pdf",
      fileType: "PDF",
      onlineOnly: false,
      copies: 1,
    });
    const searchInside = vi.fn(async () => ({
      state: "results" as const,
      query: "map",
      books: [{ itemUid: "itm_1", title: "Curse of Strahd", place: [], onlineOnly: false, matchedPages: 3, morePages: false, pages: [page(4), page(1), page(2)] }],
      moreBooks: false,
      corrections: [],
      searched: 1,
      indexing: null,
    }));
    setBackend({
      readerOpenContent: vi.fn(async () => ({ state: "open" as const, book: { ...book, lookup: true, reading: "unmarked" }, at: { page: 2 }, newerVersion: false })),
      readerFind: vi.fn(async () => two),
      readerClose,
      readerProgress,
      searchInside,
      readerPageUrl: () => "data:,",
      readerSetRtl: vi.fn(async () => undefined),
      readerOutline: vi.fn(async () => []),
    } as unknown as Backend);
    render(wrap(<Reader />));
    act(() => useReader.getState().openContent({ hash, at: { page: 2 }, highlight: ["map"], search: { text: "map", uid: "itm_1" } }));
    await waitFor(() => expect(screen.getAllByText("3 / 6").length).toBeGreaterThan(0));
    expect(searchInside).toHaveBeenCalledWith({ text: "map", itemUid: "itm_1", books: 1, pagesPerBook: 500 });
    await waitFor(() => expect(screen.getByText("Page 2 of 3 with matches")).toBeTruthy());
    fireEvent.keyDown(window, { key: "ArrowRight" });
    act(() => useReader.getState().close());
    await waitFor(() => expect(readerClose).toHaveBeenCalled());
    expect(readerProgress).not.toHaveBeenCalled();
  });
});

describe("a PDF's contents", () => {
  it("lists the bookmarks from the helper and jumps to the page picked", async () => {
    const readerOutline = vi.fn(async () => [
      { title: "Handouts", depth: 0, page: 0 },
      { title: "The letter", depth: 1, page: 3 },
      { title: "Online", depth: 0, page: null },
    ]);
    setBackend({
      readerOutline,
      readerPageUrl: () => "data:,",
      readerSetRtl: vi.fn(async () => undefined),
    } as unknown as Backend);
    render(wrap(<PagedReader book={{ ...book, lookup: false }} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
    expect(readerOutline).toHaveBeenCalledWith(book.token);
    fireEvent.click(await screen.findByRole("button", { name: "Contents" }));
    const letter = screen.getByRole("button", { name: "The letter" });
    expect((screen.getByRole("button", { name: "Online" }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(letter);
    expect(screen.getAllByText("4 / 6").length).toBeGreaterThan(0);
  });

  it("has no contents button without bookmarks", async () => {
    const readerOutline = vi.fn(async () => []);
    setBackend({ readerOutline, readerPageUrl: () => "data:,", readerSetRtl: vi.fn(async () => undefined) } as unknown as Backend);
    render(wrap(<PagedReader book={book} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />));
    await waitFor(() => expect(readerOutline).toHaveBeenCalled());
    expect(screen.queryByRole("button", { name: "Contents" })).toBeNull();
  });
});
