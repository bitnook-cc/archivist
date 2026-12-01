import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type LibraryInfo, type RecentLibrary } from "../../api";
import { queryClient } from "../../api/queries";
import { useUI } from "../../state/store";
import { SplitView, TooltipProvider } from "../../ui";
import { InspectorStrip } from "./Inspector";
import { LibrarySidebar } from "./LibrarySidebar";

const library = { root: "D:\\Libraries\\Comics", name: "Comics", kind: "comics", session: 4 } as LibraryInfo;
const recent: RecentLibrary[] = [
  { root: library.root, name: "Comics", kind: "comics", openedAt: "2026-11-23T09:00:00Z", available: true },
  { root: "D:\\Libraries\\RPG", name: "Tabletop", kind: "ttrpg", openedAt: "2026-11-22T09:00:00Z", available: true },
  { root: "E:\\Books", name: "Books on the old drive", kind: "books", openedAt: "2026-11-01T09:00:00Z", available: false },
];

/** A backend answering every call with nothing, except the ones a test gives. */
function backend(overrides: Partial<Backend>): Backend {
  return new Proxy(overrides, {
    get: (target, key) => (key in target ? target[key as keyof Backend] : vi.fn(async () => null)),
  }) as Backend;
}

function show() {
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <LibrarySidebar />
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

/** Radix menus open on a pointer press (or Enter), not on a plain click. */
function openSwitcher() {
  fireEvent.keyDown(screen.getByRole("button", { name: /Switch library/ }), { key: "Enter" });
}

beforeEach(() => {
  queryClient.clear();
  useUI.setState({ library, scan: null, lookup: null });
});

afterEach(() => {
  cleanup();
  useUI.setState({ library: null });
});

describe("library switcher", () => {
  it("lists the recent libraries with Open and New, and nothing else", async () => {
    setBackend(backend({ libraryRecent: vi.fn(async () => recent) }));
    show();
    openSwitcher();
    expect(await screen.findByRole("menuitem", { name: /Tabletop/ })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: /Comics/ })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: /Books on the old drive.*Not connected/ }).getAttribute("aria-disabled")).toBe("true");
    expect(screen.getByRole("menuitem", { name: /Open Library/ })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: /New Library/ })).toBeTruthy();
    for (const gone of [/Scan for changes/, /Library settings/, /Close library/]) {
      expect(screen.queryByRole("menuitem", { name: gone })).toBeNull();
    }
  });

  it("does nothing for the library that is open", async () => {
    const libraryOpen = vi.fn();
    setBackend(backend({ libraryRecent: vi.fn(async () => recent), libraryOpen } as unknown as Partial<Backend>));
    show();
    openSwitcher();
    fireEvent.click(await screen.findByRole("menuitem", { name: /Comics/ }));
    await new Promise((r) => setTimeout(r, 50));
    expect(libraryOpen).not.toHaveBeenCalled();
  });

  it("opens the library that was picked", async () => {
    const libraryOpen = vi.fn(async () => ({ kind: "opened", info: { ...library, root: "D:\\Libraries\\RPG", name: "Tabletop" } }));
    setBackend(backend({ libraryRecent: vi.fn(async () => recent), libraryOpen } as unknown as Partial<Backend>));
    show();
    openSwitcher();
    fireEvent.click(await screen.findByRole("menuitem", { name: /Tabletop/ }));
    await waitFor(() => expect(libraryOpen).toHaveBeenCalledWith("D:\\Libraries\\RPG", false));
    await waitFor(() => expect(useUI.getState().library?.name).toBe("Tabletop"));
  });
});

describe("collapsed details", () => {
  it("is a thin strip whose button expands the panel", () => {
    useUI.setState({ inspectorOpen: false });
    const { container } = render(
      <TooltipProvider>
        <SplitView sidebar={null} inspector={<InspectorStrip />} inspectorCollapsed>
          content
        </SplitView>
      </TooltipProvider>,
    );
    expect(container.querySelector(".split--inspector-collapsed")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /Show details/ }));
    expect(useUI.getState().inspectorOpen).toBe(true);
  });
});

describe("organizing", () => {
  it("is offered, not expected: Review and Unsorted appear only once it is on", async () => {
    const stats = { all: 12, review: 3, unsorted: 9, duplicates: 0, missing: 0, toOrganize: 0, accepted: 0 };
    setBackend(backend({ libraryStats: vi.fn(async () => stats), ontologyTree: vi.fn(async () => ({ types: [], nodes: [] })) } as unknown as Partial<Backend>));
    useUI.setState({ library: { ...library, organize: false } });
    show();
    expect(await screen.findByRole("button", { name: "Organize this library…" })).toBeTruthy();
    expect(screen.queryByText("Needs review")).toBeNull();
    expect(screen.queryByText("Unsorted")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Organize this library…" }));
    expect(useUI.getState().sheet).toBe("settings");
    expect(useUI.getState().settingsSection).toBe("general");

    cleanup();
    useUI.setState({ library: { ...library, organize: true }, sheet: null });
    show();
    expect(await screen.findByText("Needs review")).toBeTruthy();
    expect(screen.getByText("Unsorted")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Organize this library…" })).toBeNull();
  });
});
