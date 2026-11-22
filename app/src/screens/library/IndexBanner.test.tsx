import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type IndexOverview, type IndexProgress, type LibraryInfo, type RecentLibrary } from "../../api";
import { queryClient } from "../../api/queries";
import { setSession } from "../../api/session";
import { checkIndexPrompt, handleIndexEvent, useIndexing } from "../../state/indexing";
import { useUI } from "../../state/store";
import { TooltipProvider } from "../../ui";
import { startForget } from "../welcome/ForgetLibrary";
import { IndexBanner, indexLine } from "./IndexBanner";

const library = { root: "D:\\Libraries\\Tabletop RPGs", name: "Tabletop RPGs", kind: "ttrpg", session: 7 } as LibraryInfo;
const overview = {
  enabled: false,
  prompt: true,
  estimate: { files: 312, pages: 14_800, bytes: 65_120_000, minutes: 25, measured: false },
} as IndexOverview;
const reading: IndexProgress = {
  session: 7,
  phase: "reading",
  pagesDone: 1_240,
  pagesTotal: 14_800,
  filesDone: 20,
  filesTotal: 312,
  paused: false,
  heldBy: null,
  waiting: 0,
  noRenderer: false,
  error: null,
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
  setSession(7);
  useIndexing.setState({ progress: null, prompt: false });
});

afterEach(() => {
  cleanup();
  useUI.setState({ library: null });
  setSession(null);
});

describe("The one-time prompt", () => {
  it("comes after a scan for an eligible library and says what it takes", async () => {
    const indexSetEnabled = vi.fn(async () => overview);
    setBackend({ indexOverview: async () => overview, indexSetEnabled } as unknown as Backend);
    await checkIndexPrompt();
    expect(useIndexing.getState().prompt).toBe(true);
    render(wrap(<IndexBanner />));
    expect(screen.getByText("Also make the text of your books searchable?")).toBeTruthy();
    expect(await screen.findByText(/About 14,800 pages · up to 62 MB and roughly 25 minutes/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Turn on" }));
    await waitFor(() => expect(indexSetEnabled).toHaveBeenCalledWith(true));
    expect(useIndexing.getState().prompt).toBe(false);
  });

  it("is remembered when the answer is Not now", async () => {
    const indexDismissPrompt = vi.fn(async () => undefined);
    setBackend({ indexOverview: async () => overview, indexDismissPrompt } as unknown as Backend);
    useIndexing.setState({ prompt: true });
    render(wrap(<IndexBanner />));
    fireEvent.click(screen.getAllByRole("button", { name: "Not now" })[0]);
    await waitFor(() => expect(indexDismissPrompt).toHaveBeenCalled());
    expect(useIndexing.getState().prompt).toBe(false);
  });

  it("does not come when the library isn't eligible or was answered", async () => {
    setBackend({ indexOverview: async () => ({ ...overview, prompt: false }) } as unknown as Backend);
    await checkIndexPrompt();
    expect(useIndexing.getState().prompt).toBe(false);
  });
});

describe("The progress line", () => {
  it("counts pages and pauses", async () => {
    const indexPause = vi.fn(async () => undefined);
    setBackend({ indexPause } as unknown as Backend);
    handleIndexEvent(reading);
    render(wrap(<IndexBanner />));
    expect(screen.getByText("Reading the text of your books… 1,240 of 14,800 pages")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Pause" }));
    await waitFor(() => expect(indexPause).toHaveBeenCalledWith(true));
    expect(await screen.findByRole("button", { name: "Resume" })).toBeTruthy();
  });

  it("stays quiet behind a scan, ignores other libraries and goes away when done", () => {
    expect(indexLine({ ...reading, phase: "paused", heldBy: "scan" })).toBeNull();
    expect(indexLine({ ...reading, phase: "waiting" })).toBeNull();
    expect(indexLine({ ...reading, paused: true })).toBe("Reading the text of your books is paused. 1,240 of 14,800 pages");
    handleIndexEvent({ ...reading, session: 6 });
    expect(useIndexing.getState().progress).toBeNull();
    handleIndexEvent(reading);
    expect(useIndexing.getState().progress).not.toBeNull();
    handleIndexEvent({ ...reading, phase: "done" });
    expect(useIndexing.getState().progress).toBeNull();
  });
});

describe("Forgetting a library from Recent", () => {
  const recent = { root: "E:\\Old drive\\Manga", name: "Manga", kind: "comics", openedAt: "", available: false } as RecentLibrary;

  it("asks about its search index when this computer has one", async () => {
    const remove = vi.fn(async () => undefined);
    const index = { folder: "m", name: "Manga", root: recent.root, rootExists: false, enabled: false, bytes: 3_200_000, lastOpened: null, current: false };
    setBackend({ indexForRoot: async () => index } as unknown as Backend);
    expect(await startForget(recent, remove)).toEqual({ library: recent, index });
    expect(remove).not.toHaveBeenCalled();
  });

  it("removes it right away when there is none", async () => {
    const remove = vi.fn(async () => undefined);
    setBackend({ indexForRoot: async () => null } as unknown as Backend);
    expect(await startForget(recent, remove)).toBeNull();
    expect(remove).toHaveBeenCalledWith(recent.root);
  });
});
