// The library points to Settings › Assistant until the assistant has described something.
import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type AssistantStatus, type Backend, type LibraryInfo } from "../../api";
import { queryClient } from "../../api/queries";
import { useUI } from "../../state/store";
import { TooltipProvider } from "../../ui";
import { AssistantHint } from "./AssistantHint";

const library = { root: "D:/Libraries/Tabletop RPGs", name: "Tabletop RPGs", kind: "ttrpg", session: 7, organize: false } as LibraryInfo;
const status = (done: number, items = 40): AssistantStatus => ({ allowed: false, progress: { items, done, queued: 0 }, command: "archivist", args: ["mcp", library.root] });

function backend(s: AssistantStatus) {
  setBackend({ assistantStatus: async () => s, providersList: async () => ({ lookups: [] }) } as unknown as Backend);
}

const wrap = (children: ReactNode) => (
  <QueryClientProvider client={queryClient}>
    <TooltipProvider>{children}</TooltipProvider>
  </QueryClientProvider>
);

const store = new Map<string, string>();
beforeAll(() =>
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
    clear: () => store.clear(),
  }),
);
afterAll(() => vi.unstubAllGlobals());
beforeEach(() => {
  queryClient.clear();
  store.clear();
  useUI.setState({ library, sheet: null, settingsSection: null });
});
afterEach(cleanup);

describe("the assistant hint", () => {
  it("points to Settings › Assistant, and is gone for this library once dismissed", async () => {
    backend(status(0));
    const { unmount } = render(wrap(<AssistantHint />));
    expect(await screen.findByText(/Claude can describe your items/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /Set up/ }));
    expect(useUI.getState().sheet).toBe("settings");
    expect(useUI.getState().settingsSection).toBe("assistant");
    expect(screen.queryByText(/Claude can describe/)).toBeNull();
    unmount();
    render(wrap(<AssistantHint />));
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByText(/Claude can describe/)).toBeNull();
  });

  it("says nothing once the assistant has described something, or with nothing to describe", async () => {
    backend(status(3));
    render(wrap(<AssistantHint />));
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByText(/Claude can describe/)).toBeNull();
    cleanup();
    queryClient.clear();
    backend(status(0, 0));
    render(wrap(<AssistantHint />));
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByText(/Claude can describe/)).toBeNull();
  });
});
