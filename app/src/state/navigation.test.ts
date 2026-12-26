import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { LibraryInfo } from "../api";
import { canGoBack, canGoForward, goBack, goForward, navButton, navKey, useNavigation } from "./navigation";
import { useReader } from "./reader";
import { useUI, type ActiveFilter } from "./store";

const library = (root: string) => ({ root, name: root, session: 1, organize: true }) as unknown as LibraryInfo;
const horror: ActiveFilter = { key: "t:1", label: "Horror", facet: "genre", facetLabel: "Genre" };
const book = { uid: "a", title: "Book A", onlineOnly: false };

const flush = () => new Promise((r) => setTimeout(r, 0));

beforeEach(async () => {
  useUI.getState().openLibrary(library("/lib"));
  await flush();
});
afterEach(() => {
  useUI.setState({ settingsDirty: false, sheetLocked: false });
  useUI.getState().closeLibrary();
  useReader.getState().reset();
});

describe("back and forward", () => {
  it("go through views, tag filters and document tabs", () => {
    const ui = useUI.getState();
    ui.go({ kind: "node", path: [7] });
    ui.select("x");
    ui.toggleFilter(horror);
    useReader.getState().open(book);
    expect(canGoBack(useNavigation.getState())).toBe(true);

    // From the document back to the filtered tag, with what was selected there.
    expect(goBack()).toBe(true);
    expect(useReader.getState().target).toBeNull();
    expect(useUI.getState().filters.map((f) => f.key)).toEqual(["t:1"]);
    expect(useUI.getState().selectedUid).toBe("x");

    goBack();
    expect(useUI.getState().view).toEqual({ kind: "node", path: [7] });
    expect(useUI.getState().filters).toEqual([]);
    goBack();
    expect(useUI.getState().view).toEqual({ kind: "list", list: "all" });
    expect(goBack()).toBe(false);

    // Forward to the document again.
    goForward();
    goForward();
    goForward();
    expect(useReader.getState().target?.uid).toBe("a");
    expect(canGoForward(useNavigation.getState())).toBe(false);
  });

  it("going somewhere new drops what was ahead; the selection alone is no new place", () => {
    const ui = useUI.getState();
    ui.go({ kind: "node", path: [1] });
    ui.go({ kind: "node", path: [2] });
    goBack();
    useUI.getState().go({ kind: "folder", path: "D&D" });
    expect(canGoForward(useNavigation.getState())).toBe(false);
    useUI.getState().select("y");
    useUI.getState().select("z");
    goBack();
    expect(useUI.getState().view).toEqual({ kind: "node", path: [1] });
    goForward();
    expect(useUI.getState().view).toEqual({ kind: "folder", path: "D&D" });
    expect(useUI.getState().selectedUid).toBe("z");
  });

  it("opens a closed document tab again", () => {
    useReader.getState().open(book);
    useReader.getState().close();
    expect(useReader.getState().tabs).toHaveLength(0);
    goBack();
    expect(useReader.getState().target?.uid).toBe("a");
  });

  it("goes through Settings sections, but not away from unsaved changes", () => {
    useUI.getState().openSettings("general");
    useUI.setState({ settingsSection: "tags" });
    goBack();
    expect(useUI.getState().sheet).toBe("settings");
    expect(useUI.getState().settingsSection).toBe("general");
    useUI.setState({ settingsDirty: true });
    expect(goBack()).toBe(false);
    expect(useUI.getState().sheet).toBe("settings");
    useUI.setState({ settingsDirty: false });
    goBack();
    expect(useUI.getState().sheet).toBeNull();
    goForward();
    expect(useUI.getState().sheet).toBe("settings");
  });

  it("stays put while files are being moved, and starts afresh with another library", async () => {
    useUI.getState().go({ kind: "node", path: [1] });
    useUI.setState({ sheetLocked: true });
    expect(goBack()).toBe(false);
    useUI.setState({ sheetLocked: false });
    useUI.getState().openLibrary(library("/other"));
    await flush();
    expect(canGoBack(useNavigation.getState())).toBe(false);
  });

  it("knows its keys and mouse buttons", () => {
    const k = (key: string, mods: Partial<KeyboardEvent> = {}) => ({ key, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, ...mods });
    expect(navKey(k("ArrowLeft", { altKey: true }), false)).toBe(-1);
    expect(navKey(k("ArrowRight", { altKey: true }), false)).toBe(1);
    expect(navKey(k("ArrowLeft"), false)).toBeNull();
    expect(navKey(k("[", { metaKey: true }), true)).toBe(-1);
    expect(navKey(k("]", { metaKey: true }), true)).toBe(1);
    expect(navKey(k("[", { altKey: true }), false)).toBeNull();
    expect([navButton(3), navButton(4), navButton(0)]).toEqual([-1, 1, null]);
  });
});
