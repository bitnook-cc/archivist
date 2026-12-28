// Cleaning up folders: what is ticked by itself, how notes are judged, and that it asks first.
import { QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type LeftoverFile, type Leftovers } from "../../api";
import { queryClient } from "../../api/queries";
import { useUI } from "../../state/store";
import { TooltipProvider } from "../../ui";
import { LeftoversSheet } from "./LeftoversSheet";

const file = (path: string, kind: LeftoverFile["kind"], more: Partial<LeftoverFile> = {}): LeftoverFile => ({ path, size: 5, kind, bound: null, copyOf: null, same: null, ...more });
const note = (path: string, same: string) => file(path, "clutter", { same });

const found: Leftovers = {
  folders: [
    { path: "in/Empty", kind: null, bytes: 0, files: [] },
    { path: "in/Heat", kind: "copy", bytes: 5, files: [file("ad.jpg", "copy", { copyOf: "Heat/ad.jpg" })] },
    { path: "in/Dune", kind: "clutter", bytes: 5, files: [note("read me.txt", "a")] },
    { path: "in/Tenet", kind: "clutter", bytes: 10, files: [note("read me.txt", "a"), note("diary.txt", "b")] },
  ],
  kept: [{ path: "in/Alien", kind: "other", bytes: 10, files: [file("Alien.mkv", "other", { bound: "item" }), file("theme.m4a", "other")] }],
};

function show() {
  const clean = vi.fn<Backend["leftoversClean"]>(async () => ({ folders: 2, files: 0, bytes: 5, stopped: false, skipped: [] }));
  setBackend({
    leftoversFind: async () => found,
    leftoversClean: clean,
    leftoversPreview: async (path: string) => ({ kind: "text", text: `text of ${path}`, cut: false }),
    onLeftoversProgress: async () => () => undefined,
  } as unknown as Backend);
  useUI.setState({ sheet: "leftovers" });
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <LeftoversSheet />
      </TooltipProvider>
    </QueryClientProvider>,
  );
  return clean;
}

const tab = async (name: RegExp) => fireEvent.click(await screen.findByRole("radio", { name }));
/** Press the button, then say yes. */
async function move(what: string) {
  fireEvent.click(await screen.findByRole("button", { name: `Move ${what} to the Recycle Bin…` }));
  await screen.findByRole("heading", { name: `Move ${what} to the Recycle Bin?` });
  fireEvent.click(screen.getByRole("button", { name: "Move to the Recycle Bin" }));
}

// The virtual lists need a height; jsdom has no layout.
beforeEach(() => {
  vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(600);
  vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(400);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  queryClient.clear();
  useUI.setState({ sheet: null });
});

describe("LeftoversSheet", () => {
  it("ticks only folders with nothing to lose, and asks first", async () => {
    const clean = show();
    fireEvent.click(await screen.findByRole("button", { name: "Move 2 folders to the Recycle Bin…" }));
    await screen.findByRole("heading", { name: "Move 2 folders to the Recycle Bin?" });
    expect(clean).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Move to the Recycle Bin" }));
    await waitFor(() => expect(clean).toHaveBeenCalledWith(["in/Empty", "in/Heat"], []));
  });

  it("says where the copy that stays is", async () => {
    show();
    fireEvent.click(await screen.findByRole("button", { name: /in\/Heat/ }));
    await screen.findByText("Identical to Heat/ad.jpg, which stays");
  });

  it("ticks a folder once every note in it was judged", async () => {
    const clean = show();
    await tab(/Download notes \(2\)/);
    // The most common note first, with its text.
    await screen.findByText("text of in/Dune/read me.txt");
    fireEvent.click(screen.getByRole("checkbox", { name: "read me.txt can go" }));
    await screen.findByRole("button", { name: "Move 3 folders to the Recycle Bin…" });
    fireEvent.click(screen.getByRole("checkbox", { name: "diary.txt can go" }));
    await screen.findByRole("button", { name: "Move 4 folders to the Recycle Bin…" });
    fireEvent.click(screen.getByRole("checkbox", { name: "read me.txt can go" }));
    await move("2 folders");
    await waitFor(() => expect(clean).toHaveBeenCalledWith(["in/Empty", "in/Heat"], []));
  });

  it("offers single files of folders that stay, but never the library's own", async () => {
    const clean = show();
    await tab(/Something else \(1\)/);
    const film = await screen.findByRole<HTMLInputElement>("checkbox", { name: "Move Alien.mkv to the Recycle Bin" });
    expect(film.disabled).toBe(true);
    fireEvent.click(screen.getByRole("checkbox", { name: "Move theme.m4a to the Recycle Bin" }));
    await move("2 folders and 1 file");
    await waitFor(() => expect(clean).toHaveBeenCalledWith(["in/Empty", "in/Heat"], ["in/Alien/theme.m4a"]));
  });

  it("finds folders by the names of their files", async () => {
    show();
    await screen.findByRole("button", { name: /in\/Empty/ });
    fireEvent.change(screen.getByRole("searchbox", { name: "Filter by name" }), { target: { value: "ad.jpg" } });
    await waitFor(() => expect(screen.queryByRole("button", { name: /in\/Empty/ })).toBeNull());
    screen.getByRole("button", { name: /in\/Heat/ });
  });
});
