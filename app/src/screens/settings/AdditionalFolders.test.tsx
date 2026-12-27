import { QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type LibraryFolder, type LibraryInfo } from "../../api";
import { queryClient } from "../../api/queries";
import { useUI } from "../../state/store";
import { TooltipProvider, useToasts } from "../../ui";
import { LibraryFoldersField, RemoveFolderDialog, useRemoveFolder } from "./AdditionalFolders";

const library = { root: "D:\\Movies", name: "Movies", kind: "movies", session: 1 } as LibraryInfo;
const here: LibraryFolder = { name: "Films", path: "E:\\Films", hint: "E:\\Films", available: true, items: 12 };
const away: LibraryFolder = { name: "Movies 2", path: null, hint: "F:\\Movies", available: false, items: 3 };

function show(backend: Partial<Backend>) {
  setBackend({ libraryFolders: async () => [here, away], ...backend } as unknown as Backend);
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <LibraryFoldersField />
        <RemoveFolderDialog />
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  queryClient.clear();
  useUI.setState({ library, scan: null, lookup: null });
  useToasts.setState({ toasts: [] });
});

afterEach(() => {
  cleanup();
  useRemoveFolder.setState({ folder: null });
  useUI.setState({ library: null });
});

describe("a library's folders", () => {
  it("lists where they are and which one isn't there", async () => {
    show({});
    expect(await screen.findByText("Films")).toBeTruthy();
    expect(screen.getByText("D:\\Movies")).toBeTruthy();
    expect(screen.getByText("12 items")).toBeTruthy();
    expect(screen.getByText("3 items · not set up on this computer")).toBeTruthy();
    expect(screen.getAllByRole("button", { name: "Locate…" })).toHaveLength(1);
  });

  it("adds the picked folder, and nothing when the dialog is cancelled", async () => {
    const pickFolder = vi.fn<() => Promise<string | null>>().mockResolvedValueOnce(null).mockResolvedValueOnce("G:\\More");
    const libraryFolderAdd = vi.fn(async () => "More");
    show({ pickFolder, libraryFolderAdd });
    const add = screen.getByRole("button", { name: "Add folder…" });
    fireEvent.click(add);
    await waitFor(() => expect(pickFolder).toHaveBeenCalledTimes(1));
    await waitFor(() => expect((add as HTMLButtonElement).disabled).toBe(false));
    expect(libraryFolderAdd).not.toHaveBeenCalled();
    fireEvent.click(add);
    await waitFor(() => expect(libraryFolderAdd).toHaveBeenCalledWith("G:\\More"));
  });

  it("asks before taking one out, and leaves its page", async () => {
    const libraryFolderRemove = vi.fn(async () => ({ items: 3, files: 3 }));
    show({ libraryFolderRemove });
    useUI.setState({ view: { kind: "folder", path: "Movies 2:/Old" } });
    act(() => useRemoveFolder.setState({ folder: away }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/forgets the 3 items in it/)).toBeTruthy();
    expect(within(dialog).getByText(/files stay exactly where they are/)).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Take Out" }));
    await waitFor(() => expect(libraryFolderRemove).toHaveBeenCalledWith("Movies 2"));
    await waitFor(() => expect(useUI.getState().view).toEqual({ kind: "list", list: "all" }));
  });
});
