// "Inside books": results grouped by book, the notes (typo, still reading), the state when search
// inside files is off, the arrow keys through the hits and opening one in the reader.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type InsidePage, type InsideResults as Results } from "../../api";
import { useReader } from "../../state/reader";
import { useUI } from "../../state/store";
import { TooltipProvider } from "../../ui";
import { InsideResults } from "./InsideResults";

const hash = (c: string) => "b3:" + c.repeat(64);
const page = (h: string, n: number, over: Partial<InsidePage> = {}): InsidePage => ({
  citation: { hash: h, page: n, label: n > 1 ? String(n - 1) : null, cite: `${h}#p=${n}` },
  at: { page: n },
  heading: null,
  snippet: "…make a special melee attack, a grapple…",
  highlights: [[32, 39]],
  matches: 2,
  path: "D&D/5e/Player's Handbook.pdf",
  fileType: "PDF",
  onlineOnly: false,
  copies: 1,
  ...over,
});

const results: Results = {
  state: "results",
  query: "grapple",
  books: [
    {
      itemUid: "itm_1",
      title: "Player's Handbook",
      place: ["D&D", "5e", "Core Rules"],
      onlineOnly: false,
      matchedPages: 5,
      morePages: true,
      pages: [page(hash("a"), 196), page(hash("a"), 1), page(hash("b"), 3, { path: "D&D/5e/Handouts.pdf" })],
    },
    {
      itemUid: "itm_2",
      title: "Tomb of Annihilation",
      place: [],
      onlineOnly: true,
      matchedPages: 1,
      morePages: false,
      pages: [page(hash("c"), 10, { path: null, onlineOnly: true })],
    },
  ],
  moreBooks: false,
  corrections: [{ from: "grappel", to: "grapple" }],
  searched: 12,
  indexing: { indexed: 8, eligible: 12 },
};

function show(searchInside: Backend["searchInside"]) {
  setBackend({ searchInside } as unknown as Backend);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrap = (c: ReactNode) => (
    <QueryClientProvider client={client}>
      <TooltipProvider>{c}</TooltipProvider>
    </QueryClientProvider>
  );
  return render(wrap(<InsideResults />));
}

afterEach(() => {
  cleanup();
  useUI.setState({ insideQuery: "", insideReading: null, filters: [], view: { kind: "list", list: "all" }, library: null });
  useReader.setState({ target: null });
});

describe("Inside books", () => {
  it("asks for words before the first search", () => {
    const searchInside = vi.fn();
    show(searchInside);
    expect(screen.getByText("Search inside your books")).toBeTruthy();
    expect(searchInside).not.toHaveBeenCalled();
  });

  it("shows pages grouped by book, with page numbers, matches, bold words and notes", async () => {
    const searchInside = vi.fn(async () => results);
    act(() => useUI.setState({ insideQuery: "grappel", view: { kind: "node", id: 4 } }));
    show(searchInside);
    await waitFor(() => expect(screen.getByText("Player's Handbook")).toBeTruthy());
    expect(searchInside).toHaveBeenCalledWith({ text: "grappel", nodeId: 4 });
    expect(screen.getByText("D&D › 5e › Core Rules")).toBeTruthy();
    expect(screen.getByText("p. 195")).toBeTruthy();
    expect(screen.getByText("page 2")).toBeTruthy();
    expect(screen.getAllByText("2 matches").length).toBe(4);
    expect(document.querySelectorAll(".inside-hit__snippet b")[0].textContent).toBe("grapple");
    // Two files of one book: each hit says which.
    expect(screen.getByText("Handouts.pdf")).toBeTruthy();
    expect(screen.getByText("online-only")).toBeTruthy();
    expect(screen.getByText(/instead of “grappel”/)).toBeTruthy();
    expect(screen.getByText(/Still reading the text of your books \(8 of 12 files\)/)).toBeTruthy();
    expect(screen.getByText("More in this book")).toBeTruthy();
  });

  it("moves through the hits with the arrow keys and opens one in the reader", async () => {
    show(vi.fn(async () => results));
    act(() => useUI.setState({ insideQuery: "grappel" }));
    await waitFor(() => expect(screen.getByText("Player's Handbook")).toBeTruthy());
    const hits = Array.from(document.querySelectorAll<HTMLElement>("[data-hit]"));
    expect(hits).toHaveLength(4);
    hits[0].focus();
    fireEvent.keyDown(hits[0], { key: "ArrowDown" });
    expect(document.activeElement).toBe(hits[1]);
    fireEvent.keyDown(hits[1], { key: "End" });
    expect(document.activeElement).toBe(hits[3]);
    fireEvent.keyDown(hits[3], { key: "ArrowUp" });
    expect(document.activeElement).toBe(hits[2]);
    fireEvent.click(hits[2]);
    const target = useReader.getState().target;
    expect(target?.title).toBe("Player's Handbook");
    expect(target?.content).toEqual({
      hash: hash("b"),
      at: { page: 3 },
      highlight: ["grapple"],
      snippet: results.state === "results" ? results.books[0].pages[2].snippet : "",
      search: { text: "grapple", uid: "itm_1" },
    });
  });

  it("says when search inside files is off, with the way to Settings", async () => {
    show(vi.fn(async () => ({ state: "off" as const })));
    act(() => useUI.setState({ insideQuery: "grapple" }));
    await waitFor(() => expect(screen.getByText("Search inside files is off")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Open Settings" }));
    expect(useUI.getState().sheet).toBe("settings");
    expect(useUI.getState().settingsSection).toBe("search");
  });

  it("says when nothing is found, and offers to clear the filters", async () => {
    const empty: Results = { ...results, books: [], corrections: [], indexing: null };
    show(vi.fn(async () => empty));
    act(() => useUI.setState({ insideQuery: "xyz", insideReading: "read" }));
    await waitFor(() => expect(screen.getByText("No pages with “grapple” here")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(useUI.getState().insideReading).toBeNull();
  });
});
