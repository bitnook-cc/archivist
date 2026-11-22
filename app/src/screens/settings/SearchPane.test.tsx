import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type IndexList, type IndexOverview, type LibraryInfo } from "../../api";
import { queryClient } from "../../api/queries";
import { useIndexing } from "../../state/indexing";
import { useUI } from "../../state/store";
import { TooltipProvider } from "../../ui";
import { SearchPane } from "./SearchPane";

const library = { root: "D:\\Libraries\\Tabletop RPGs", name: "Tabletop RPGs", kind: "ttrpg", session: 3 } as LibraryInfo;

const off: IndexOverview = {
  enabled: false,
  prompt: true,
  promptDismissed: false,
  exists: false,
  copyOf: null,
  estimate: { files: 312, pages: 14_800, bytes: 65_120_000, minutes: 3, measured: false },
  pagesDone: 0,
  pagesTotal: 14_800,
  filesWaiting: 312,
  onlineOnlyWaiting: 0,
  looksScanned: 0,
  bytes: 0,
  totalBytes: 23_400_000,
  noRenderer: false,
  paused: false,
  progress: null,
};
const on: IndexOverview = { ...off, enabled: true, prompt: false, promptDismissed: true, exists: true, pagesDone: 1_240, bytes: 5_000_000, onlineOnlyWaiting: 4, looksScanned: 2 };
const list: IndexList = {
  totalBytes: 28_400_000,
  indexes: [
    { folder: "novels", name: "Novels", root: "D:\\Libraries\\Novels", rootExists: true, enabled: true, bytes: 23_400_000, lastOpened: null, current: false },
    { folder: "rpg", name: "Tabletop RPGs", root: library.root, rootExists: true, enabled: true, bytes: 5_000_000, lastOpened: null, current: true },
  ],
};

function wrap(children: ReactNode) {
  return (
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>{children}</TooltipProvider>
    </QueryClientProvider>
  );
}

beforeEach(() => {
  queryClient.clear();
  useUI.setState({ library });
  useIndexing.setState({ progress: null, prompt: false });
});

afterEach(() => {
  cleanup();
  useUI.setState({ library: null });
});

describe("Settings › Search inside files", () => {
  it("shows the estimate and turns it on", async () => {
    const indexSetEnabled = vi.fn(async () => on);
    setBackend({ indexOverview: async () => off, indexesList: async () => ({ totalBytes: 0, indexes: [] }), indexSetEnabled } as unknown as Backend);
    render(wrap(<SearchPane />));
    expect(await screen.findByText("14,800 pages")).toBeTruthy();
    expect(screen.getByText("312 files")).toBeTruthy();
    expect(screen.getByText("No search indexes on this computer.")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Turn on" }));
    await waitFor(() => expect(indexSetEnabled).toHaveBeenCalledWith(true, undefined));
  });

  it("turns off with Keep or Delete, showing what Delete frees", async () => {
    const indexSetEnabled = vi.fn(async () => off);
    setBackend({ indexOverview: async () => on, indexesList: async () => list, indexSetEnabled } as unknown as Backend);
    render(wrap(<SearchPane />));
    expect(await screen.findByText(/1,240 of 14,800 pages read/)).toBeTruthy();
    expect(screen.getByText(/4 files wait until they are on this computer/)).toBeTruthy();
    expect(screen.getByText(/2 books look scanned/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Turn off…" }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByRole("button", { name: /Delete it \(frees 4\.8 MB\)/ })).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep the text" }));
    await waitFor(() => expect(indexSetEnabled).toHaveBeenCalledWith(false, false));

    fireEvent.click(screen.getByRole("button", { name: "Turn off…" }));
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: /Delete it/ }));
    await waitFor(() => expect(indexSetEnabled).toHaveBeenCalledWith(false, true));
  });

  it("lists the space indexes use and deletes one, all, or unused text", async () => {
    const indexesDelete = vi.fn(async () => ({ deleted: 1, bytes: 23_400_000, busy: 0 }));
    const indexPurgeUnused = vi.fn(async () => 3);
    setBackend({ indexOverview: async () => on, indexesList: async () => list, indexesDelete, indexPurgeUnused } as unknown as Backend);
    render(wrap(<SearchPane />));
    expect(await screen.findByText("27 MB")).toBeTruthy();
    expect(screen.getByText("· this library")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Delete the search index of Novels" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(indexesDelete).toHaveBeenCalledWith("novels"));

    fireEvent.click(await screen.findByRole("button", { name: "Delete all…" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete all" }));
    await waitFor(() => expect(indexesDelete).toHaveBeenLastCalledWith(undefined));

    fireEvent.click(await screen.findByRole("button", { name: "Delete unused text now" }));
    await waitFor(() => expect(indexPurgeUnused).toHaveBeenCalled());
  });
});
