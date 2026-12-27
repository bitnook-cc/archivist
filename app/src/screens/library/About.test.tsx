import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type Facet, type Item } from "../../api";
import { useUI } from "../../state/store";
import { About } from "./About";

const facets: Facet[] = [
  { id: "genre", label: "Genre", values: 2, items: 2, folderLevel: false, derived: false },
  { id: "writer", label: "Writer", values: 0, items: 0, folderLevel: false, derived: false },
  { id: "decade", label: "Decade", values: 1, items: 1, folderLevel: false, derived: true },
];

const item = {
  uid: "itm_1",
  title: "Saga v01",
  status: "filed",
  path: [],
  fields: {},
  thumb: null,
  thumbLarge: null,
  fileCount: 1,
  size: 1,
  duplicate: false,
  missing: false,
  onlineOnly: false,
  reading: "unmarked",
  progress: null,
  readKind: "comic",
  facts: {},
  folder: "",
  added: "2026-01-01T00:00:00Z",
  formats: [{ format: "CBZ", namedAs: null }],
  files: [],
  signals: [],
  tags: [
    { id: 10, facet: "genre", name: "Sci-Fi", source: "comicinfo" },
    { id: 11, facet: "genre", name: "Drama", source: "provider:comicvine" },
  ],
  details: { year: "2012", series_year: "2012", publisher: "Image", pages: "160" },
  cloud: { download: null, freeUp: null, useFinder: false },
  cover: null,
  partOf: null,
  matched: false, parts: [],
} as Item;

function fakeBackend(overrides: Partial<Backend> = {}) {
  const b = {
    facetsList: vi.fn(async () => facets),
    tagValues: vi.fn(async () => [
      { id: 12, name: "Space Opera", count: 4 },
      { id: 10, name: "Sci-Fi", count: 9 },
    ]),
    itemTagAdd: vi.fn(async (_uid: string, facet: string, name: string) => ({ id: 99, facet, name, source: "user" })),
    itemTagRemove: vi.fn(async () => undefined),
    providersList: vi.fn(async () => ({ lookups: [], auto: false, busy: false })),
    ...overrides,
  };
  setBackend(b as unknown as Backend);
  return b;
}

function wrap(children: ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return <QueryClientProvider client={qc}>{children}</QueryClientProvider>;
}

afterEach(() => {
  cleanup();
  useUI.setState({ filters: [], library: null });
});

describe("About section", () => {
  it("shows details with plain labels and tags grouped by their group", async () => {
    fakeBackend();
    useUI.setState({ library: { root: "R", name: "L", kind: "comics", levels: ["publisher", "series"], tagLevels: [], template: "", organize: true, types: [], hiddenTypes: [], extensions: [], warnings: [], session: 1 } });
    render(wrap(<About item={item} />));
    expect(await screen.findByText("Genre")).toBeTruthy();
    expect(screen.getByText("Release year")).toBeTruthy();
    expect(screen.getByText("Series start year")).toBeTruthy();
    // A folder level is not repeated as a detail.
    expect(screen.queryByText("Image")).toBeNull();
    expect(screen.getByRole("button", { name: /Drama \(From ComicVine\)/ })).toBeTruthy();
    expect(screen.getByRole("button", { name: /Sci-Fi \(Read from the comic’s details\)/ })).toBeTruthy();
    // Groups without tags are offered, not listed.
    expect(screen.queryByText("Writer")).toBeNull();
  });

  it("adds a tag from the type-ahead, or a new one on Enter", async () => {
    const b = fakeBackend();
    render(wrap(<About item={item} />));
    fireEvent.click(await screen.findByRole("button", { name: "Add a tag to Genre" }));
    const input = screen.getByRole("combobox", { name: "Add a tag to Genre" });
    fireEvent.change(input, { target: { value: "spa" } });
    // Values the item already has are not offered again.
    await screen.findByRole("option", { name: /Space Opera/ });
    expect(screen.queryByRole("option", { name: /Sci-Fi/ })).toBeNull();
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(b.itemTagAdd).toHaveBeenCalledWith("itm_1", "genre", "Space Opera"));
    fireEvent.change(input, { target: { value: "Cosmic Horror" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(b.itemTagAdd).toHaveBeenCalledWith("itm_1", "genre", "Cosmic Horror"));
  });

  it("removes a tag and filters by one", async () => {
    const b = fakeBackend();
    render(wrap(<About item={item} />));
    fireEvent.click(await screen.findByRole("button", { name: "Remove Drama" }));
    await waitFor(() => expect(b.itemTagRemove).toHaveBeenCalledWith("itm_1", 11));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /Sci-Fi \(/ }));
    });
    expect(useUI.getState().filters).toEqual([{ key: "t:10", label: "Sci-Fi", facet: "genre", facetLabel: "Genre" }]);
  });
});
