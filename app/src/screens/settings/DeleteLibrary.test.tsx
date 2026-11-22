import { QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type LibraryDeleted, type LibraryInfo } from "../../api";
import { queryClient } from "../../api/queries";
import { useUI } from "../../state/store";
import { TooltipProvider, useToasts } from "../../ui";
import { askDeleteLibrary, DeleteLibraryDialog, useDeleteLibrary } from "./DeleteLibrary";

const library = { root: "D:\\Libraries\\Comics", name: "Comics", kind: "comics", session: 4 } as LibraryInfo;
const deleted: LibraryDeleted = { name: "Comics", root: library.root, indexBytes: 0, metaBytes: 120_000, leftover: null, error: null };

function show() {
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <DeleteLibraryDialog />
      </TooltipProvider>
    </QueryClientProvider>,
  );
  act(() => askDeleteLibrary());
}

beforeEach(() => {
  queryClient.clear();
  useUI.setState({ library, scan: null, lookup: null, sheetLocked: false });
  useToasts.setState({ toasts: [] });
});

afterEach(() => {
  cleanup();
  useDeleteLibrary.setState({ asking: false });
  useUI.setState({ library: null });
});

describe("Delete Library", () => {
  it("says what is forgotten and starts on Cancel", async () => {
    const libraryDelete = vi.fn(async () => deleted);
    setBackend({ libraryDelete } as unknown as Backend);
    show();
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByRole("heading", { name: "Delete the library “Comics”?" })).toBeTruthy();
    expect(within(dialog).getByText(/Your files and folders stay exactly where they are/)).toBeTruthy();
    expect(document.activeElement).toBe(within(dialog).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(libraryDelete).not.toHaveBeenCalled();
    expect(useUI.getState().library).toBe(library);
  });

  it("deletes, shows the Welcome screen and says the files are untouched", async () => {
    const libraryDelete = vi.fn(async () => deleted);
    setBackend({ libraryDelete } as unknown as Backend);
    show();
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete Library" }));
    await waitFor(() => expect(useUI.getState().library).toBeNull());
    expect(libraryDelete).toHaveBeenCalledTimes(1);
    const toasts = useToasts.getState().toasts;
    const t = toasts[toasts.length - 1];
    expect(t.title).toBe("Deleted the library “Comics”.");
    expect(t.description).toBe("Your files are untouched.");
  });

  it("keeps the library open when the shell refuses", async () => {
    setBackend({
      libraryDelete: async () => {
        throw "An Organize run was interrupted. Finish or undo it first, so no half-moved files are lost.";
      },
    } as unknown as Backend);
    show();
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete Library" }));
    await waitFor(() => expect(useToasts.getState().toasts.length).toBe(1));
    expect(useUI.getState().library).toBe(library);
    expect(String(useToasts.getState().toasts[0].description)).toMatch(/Finish or undo it first/);
  });

  it("waits while a scan runs", async () => {
    setBackend({ libraryDelete: vi.fn() } as unknown as Backend);
    useUI.setState({ scan: { phase: "walking" } as never });
    show();
    const dialog = await screen.findByRole("dialog");
    expect((within(dialog).getByRole("button", { name: "Delete Library" }) as HTMLButtonElement).disabled).toBe(true);
    expect(within(dialog).getByText(/as soon as that’s done/)).toBeTruthy();
  });
});
