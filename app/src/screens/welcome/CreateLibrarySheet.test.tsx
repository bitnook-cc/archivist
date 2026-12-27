// Creating a library: the folder says which kind fits, and the open library stays until then.
import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type FolderGuess, type LibraryInfo } from "../../api";
import { queryClient } from "../../api/queries";
import { useUI } from "../../state/store";
import { handleMenu } from "../../state/useMenuEvents";
import { TooltipProvider } from "../../ui";
import { CreateLibrarySheet, guessText } from "./CreateLibrarySheet";

const presets = ["comics", "books", "movies"].map((id) => ({ id, label: id[0].toUpperCase() + id.slice(1), description: "" }));

function show(guess: FolderGuess) {
  const libraryCreate = vi.fn(async () => ({ root: "/v", kind: "movies", session: 2 }) as LibraryInfo);
  setBackend({ presets: async () => presets, pickFolder: async () => "/v", folderGuess: async () => guess, libraryCreate } as unknown as Backend);
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <CreateLibrarySheet open onOpenChange={() => undefined} />
      </TooltipProvider>
    </QueryClientProvider>,
  );
  return libraryCreate;
}

afterEach(() => {
  cleanup();
  queryClient.clear();
  useUI.setState({ library: null, sheet: null });
});

describe("the kind of a new library", () => {
  it("is suggested by what the folder holds", async () => {
    const create = show({ kind: "movies", mostly: "videos", count: 312, files: 320 });
    expect(await screen.findByText("Mostly videos (312 files): Movies fits.")).toBeTruthy();
    expect(screen.getByRole("radio", { name: /Movies/ }).getAttribute("aria-checked")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: "Create library" }));
    await waitFor(() => expect(create).toHaveBeenCalledWith("/v", "v", "movies", false));
  });

  it("is left to the user when the folder doesn't say", async () => {
    show({ kind: null, mostly: "pdfs", count: 20, files: 20 });
    expect(await screen.findByText("Mostly PDFs (20 files). Choose what they are.")).toBeTruthy();
    for (const r of screen.getAllByRole("radio")) expect(r.getAttribute("aria-checked")).toBe("false");
    const button = screen.getByRole("button", { name: "Create library" }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    fireEvent.click(screen.getByRole("radio", { name: /Books/ }));
    expect(button.disabled).toBe(false);
  });

  it("says so when there is nothing yet", () => {
    expect(guessText({ kind: null, mostly: null, count: 0, files: 0 })).toBe("No comics, books or videos found in this folder yet.");
  });
});

it("New Library keeps the open library", async () => {
  const libraryClose = vi.fn();
  setBackend({ libraryClose } as unknown as Backend);
  const library = { root: "/a", kind: "comics", session: 1 } as LibraryInfo;
  useUI.setState({ library });
  await handleMenu("new-library");
  expect(useUI.getState()).toMatchObject({ library, sheet: "create" });
  expect(libraryClose).not.toHaveBeenCalled();
});
