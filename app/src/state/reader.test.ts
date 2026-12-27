import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MAX_TABS, titleTab, useReader } from "./reader";
import { useUI } from "./store";

const item = (uid: string) => ({ uid, title: `Book ${uid}`, onlineOnly: false });

afterEach(() => useReader.getState().reset());

describe("reader tabs", () => {
  it("opens each document in its own tab, and an open one in the tab it has", () => {
    const r = useReader.getState();
    r.open(item("a"));
    r.open(item("b"));
    let s = useReader.getState();
    expect(s.tabs.map((t) => t.uid)).toEqual(["a", "b"]);
    expect(s.target?.uid).toBe("b");
    r.open(item("a"));
    s = useReader.getState();
    expect(s.tabs).toHaveLength(2);
    expect(s.target?.uid).toBe("a");
  });

  it("goes home without closing anything, and back", () => {
    const r = useReader.getState();
    r.open(item("a"));
    const key = useReader.getState().active;
    r.show(null);
    expect(useReader.getState().target).toBeNull();
    expect(useReader.getState().tabs).toHaveLength(1);
    r.show(key);
    expect(useReader.getState().target?.uid).toBe("a");
  });

  it("closing the tab shown goes home; closing another leaves the shown one", () => {
    const r = useReader.getState();
    r.open(item("a"));
    const a = useReader.getState().active!;
    r.open(item("b"));
    r.close(a);
    expect(useReader.getState().target?.uid).toBe("b");
    r.close();
    expect(useReader.getState().target).toBeNull();
    expect(useReader.getState().tabs).toHaveLength(0);
  });

  it("keeps at most a few tabs, closing the oldest", () => {
    const r = useReader.getState();
    for (let i = 0; i <= MAX_TABS; i++) r.open(item(String(i)));
    const uids = useReader.getState().tabs.map((t) => t.uid);
    expect(uids).toHaveLength(MAX_TABS);
    expect(uids[0]).toBe("1");
  });

  it("names a tab opened from a search hit once its book is known", () => {
    useReader.getState().openContent({ hash: "b3:" + "a".repeat(64), at: { page: 2 } });
    const key = useReader.getState().active!;
    titleTab(key, "Curse of Strahd");
    expect(useReader.getState().target?.title).toBe("Curse of Strahd");
  });
});

describe("tabs kept per library", () => {
  // A storage of its own (Node's built-in localStorage does nothing without a file).
  const stored = new Map<string, string>();
  beforeEach(() =>
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => stored.get(k) ?? null,
      setItem: (k: string, v: string) => void stored.set(k, v),
      removeItem: (k: string) => void stored.delete(k),
    }),
  );
  afterAll(() => vi.unstubAllGlobals());
  const lib = (root: string, session: number) => ({ root, name: root, kind: "ttrpg", levels: [], tagLevels: [], template: "", organize: false, types: [], hiddenTypes: [], extensions: [], warnings: [], session });

  it("come back when the library opens again, their books opening when first shown", () => {
    useUI.setState({ library: lib("D:/RPG", 1) });
    const r = useReader.getState();
    r.open(item("a"));
    r.openContent({ hash: "b3:" + "c".repeat(64), at: { page: 3 } }, "Rulebook");
    // Another library: its own tabs (none), then back.
    useUI.setState({ library: lib("D:/Comics", 2) });
    expect(useReader.getState().tabs).toHaveLength(0);
    useUI.setState({ library: lib("D:/RPG", 3) });
    const s = useReader.getState();
    expect(s.tabs.map((t) => [t.uid, t.title, !!t.content])).toEqual([
      ["a", "Book a", false],
      ["", "Rulebook", true],
    ]);
    expect(s.active).toBeNull();
    expect(s.tabs.every((t) => !t.loaded)).toBe(true);
    s.show(s.tabs[0].key);
    expect(useReader.getState().tabs[0].loaded).toBe(true);
    expect(useReader.getState().tabs[1].loaded).toBe(false);
    // Closing a tab is kept too.
    useReader.getState().close(useReader.getState().tabs[1].key);
    useUI.setState({ library: lib("D:/RPG", 4) });
    expect(useReader.getState().tabs.map((t) => t.uid)).toEqual(["a"]);
    useUI.setState({ library: null });
  });
});
