// Asking look-ups about the whole library, filed items included.
import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type LibraryInfo, type Lookup } from "../../api";
import { queryClient } from "../../api/queries";
import { useUI } from "../../state/store";
import { TooltipProvider } from "../../ui";
import { AskAllButton } from "./AskLookups";

const tmdb = { id: "tmdb", kind: "tmdb", name: "TMDB", summary: "", ready: true, local: false } as Lookup;
const model = { id: "ai-model", kind: "llm", name: "Your AI model", summary: "", ready: true, local: false } as Lookup;

function show(lookups: Lookup[]) {
  const providersRun = vi.fn<Backend["providersRun"]>(async () => undefined);
  setBackend({ providersRun, providersList: async () => ({ lookups, auto: false, busy: false }) } as unknown as Backend);
  useUI.setState({ library: { root: "E:/Movies", kind: "movies", session: 1 } as LibraryInfo });
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <AskAllButton count={1467} />
      </TooltipProvider>
    </QueryClientProvider>,
  );
  return providersRun;
}

afterEach(() => {
  cleanup();
  queryClient.clear();
  useUI.setState({ library: null });
});

describe("AskAllButton", () => {
  it("asks about everything only after a confirmation", async () => {
    const run = show([tmdb]);
    fireEvent.click(await screen.findByRole("button", { name: "Ask TMDB…" }));
    await screen.findByRole("heading", { name: "Ask TMDB about 1,467 items?" });
    expect(screen.queryByText(/charged to your account/)).toBeNull();
    expect(run).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Ask" }));
    await waitFor(() => expect(run).toHaveBeenCalledWith({ kind: "all" }));
  });

  it("says when an AI model is asked, and that it may cost something", async () => {
    show([tmdb, model]);
    fireEvent.click(await screen.findByRole("button", { name: /^Ask TMDB and your AI model/ }));
    await screen.findByText("Your AI model is only asked about what TMDB doesn’t know. That may be charged to your account.");
  });

  it("isn't there while no look-up is ready", async () => {
    show([{ ...tmdb, ready: false }]);
    await waitFor(() => expect(queryClient.isFetching()).toBe(0));
    expect(screen.queryByRole("button")).toBeNull();
  });
});
