import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useUI } from "../../state/store";
import { setBackend, type Backend, type FileEntry, type Item, type ItemSummary } from "../../api";
import { useToasts } from "../../ui";
import { fileToShow, ItemContextMenu } from "./ItemContextMenu";
import { RemoveMissingDialog, useRemoveMissing } from "./RemoveMissing";

const file = (path: string, more: Partial<FileEntry> = {}): FileEntry =>
  ({ hash: "b3:00", path, size: 1, role: "main", preferred: false, mediaType: "application/pdf", state: "present", format: "PDF", namedAs: null, ...more }) as FileEntry;

const items = [{ uid: "u1", title: "Curse of Strahd" }, { uid: "u2", title: "Saga v01" }] as ItemSummary[];

function show(onActivate = vi.fn()) {
  render(
    <ItemContextMenu items={items} onActivate={onActivate}>
      <div role="listbox">
        <div role="option" id="item-u1">
          <span>Curse of Strahd</span>
        </div>
        <div role="option" id="row-u2">
          Saga v01
        </div>
        <div data-testid="empty">between the items</div>
      </div>
    </ItemContextMenu>,
  );
  return onActivate;
}

afterEach(() => {
  cleanup();
  useRemoveMissing.setState({ target: null });
  useToasts.setState({ toasts: [] });
});

describe("right-click on an item", () => {
  it("offers Open and Show in folder, and shows the item's preferred file", async () => {
    const itemGet = vi.fn(async () => ({ uid: "u1", files: [file("Strahd/Maps/castle.jpg", { role: "extra" }), file("Strahd/Curse of Strahd.pdf", { preferred: true })] }) as unknown as Item);
    const revealPath = vi.fn(async () => undefined);
    setBackend({ itemGet, revealPath } as unknown as Backend);
    show();
    fireEvent.contextMenu(screen.getByText("Curse of Strahd"));
    expect(await screen.findByRole("menuitem", { name: "Open" })).toBeTruthy();
    fireEvent.click(screen.getByRole("menuitem", { name: "Show in folder" }));
    await waitFor(() => expect(revealPath).toHaveBeenCalledWith("Strahd/Curse of Strahd.pdf"));
    expect(itemGet).toHaveBeenCalledWith("u1");
  });

  it("opens the item that was right-clicked in the list", async () => {
    setBackend({} as Backend);
    const onActivate = show();
    fireEvent.contextMenu(screen.getByText("Saga v01"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Open" }));
    expect(onActivate).toHaveBeenCalledWith(items[1]);
  });

  it("shows no menu between the items", () => {
    setBackend({} as Backend);
    show();
    fireEvent.contextMenu(screen.getByTestId("empty"));
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("says so when none of the item's files is on disk", async () => {
    const revealPath = vi.fn();
    setBackend({ itemGet: vi.fn(async () => ({ uid: "u1", files: [file("gone.pdf", { state: "missing", preferred: true })] })), revealPath } as unknown as Backend);
    show();
    fireEvent.contextMenu(screen.getByText("Curse of Strahd"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Show in folder" }));
    await waitFor(() => expect(useToasts.getState().toasts.slice(-1)[0]?.title).toBe("This item’s files can’t be found"));
    expect(revealPath).not.toHaveBeenCalled();
  });
});

describe("fileToShow", () => {
  it("prefers the preferred file, then the main one, skipping missing files", () => {
    expect(fileToShow([file("a.jpg", { role: "page" }), file("b.pdf", { preferred: true })])?.path).toBe("b.pdf");
    expect(fileToShow([file("a.jpg", { role: "extra" }), file("b.pdf")])?.path).toBe("b.pdf");
    expect(fileToShow([file("b.pdf", { preferred: true, state: "missing" }), file("c.zip", { role: "extra" })])?.path).toBe("c.zip");
    expect(fileToShow([file("b.pdf", { state: "missing" })])).toBeUndefined();
  });
});

describe("several selected items", () => {
  it("are all marked by a right-click on one of them", async () => {
    const itemsSetReading = vi.fn(async () => 2);
    setBackend({ itemsSetReading } as unknown as Backend);
    const formats = [{ format: "MKV", namedAs: null }];
    const eps = ["e1", "e2", "e3"].map((uid) => ({ uid, title: uid, reading: "unmarked", readKind: null, formats, missing: false })) as unknown as ItemSummary[];
    useUI.setState({ selection: ["e1", "e2"], selectedUid: "e2" });
    render(
      <ItemContextMenu items={eps} onActivate={vi.fn()}>
        <div role="listbox">
          <div role="option" id="item-e1">Pilot</div>
          <div role="option" id="item-e3">Finale</div>
        </div>
      </ItemContextMenu>,
    );
    fireEvent.contextMenu(screen.getByText("Pilot"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Mark as watched" }));
    await waitFor(() => expect(itemsSetReading).toHaveBeenCalledWith({ uids: ["e1", "e2"] }, "read"));
    expect(useUI.getState().selection).toEqual(["e1", "e2"]);
    // An item outside the selection is chosen instead.
    fireEvent.contextMenu(screen.getByText("Finale"));
    await screen.findByRole("menuitem", { name: "Play" });
    expect(useUI.getState().selectedUid).toBe("e3");
    useUI.setState({ selection: [], selectedUid: null });
  });
});

describe("removing a missing item", () => {
  it("is offered only for an item whose files are gone, and asks first", async () => {
    const itemsForgetMissing = vi.fn(async () => ({ items: 1, files: 1 }));
    setBackend({ itemsForgetMissing } as unknown as Backend);
    const missing = [{ uid: "u1", title: "Curse of Strahd", missing: true }, { uid: "u2", title: "Saga v01", missing: false }] as ItemSummary[];
    render(
      <>
        <ItemContextMenu items={missing} onActivate={vi.fn()}>
          <div role="listbox">
            <div role="option" id="item-u1">Curse of Strahd</div>
            <div role="option" id="item-u2">Saga v01</div>
          </div>
        </ItemContextMenu>
        <RemoveMissingDialog />
      </>,
    );
    fireEvent.contextMenu(screen.getByText("Saga v01"));
    await screen.findByRole("menuitem", { name: "Open" });
    expect(screen.queryByRole("menuitem", { name: /Remove from library/ })).toBeNull();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    cleanup();
    render(
      <>
        <ItemContextMenu items={missing} onActivate={vi.fn()}>
          <div role="listbox">
            <div role="option" id="item-u1">Curse of Strahd</div>
          </div>
        </ItemContextMenu>
        <RemoveMissingDialog />
      </>,
    );
    fireEvent.contextMenu(screen.getByText("Curse of Strahd"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Remove from library…" }));
    expect(await screen.findByRole("dialog", { name: "Remove “Curse of Strahd” from the library?" })).toBeTruthy();
    expect(itemsForgetMissing).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(itemsForgetMissing).toHaveBeenCalledWith(["u1"]));
    await waitFor(() => expect(useToasts.getState().toasts.slice(-1)[0]?.title).toBe("Removed 1 item from the library"));
  });
});
