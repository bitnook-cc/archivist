import { afterEach, describe, expect, it } from "vitest";
import { MAX_TABS, titleTab, useReader } from "./reader";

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
