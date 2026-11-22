import { describe, expect, it, vi } from "vitest";
import { changedText, detailsUnreadableText, dismissOnlineOnly, noticeFor, onlineOnlyText, useUI } from "./store";

describe("UI store", () => {
  it("a locked sheet can't be replaced (F5)", () => {
    const s = useUI.getState();
    s.openSheet("organize");
    s.lockSheet(true);
    useUI.getState().openSheet("settings");
    expect(useUI.getState().sheet).toBe("organize");
    useUI.getState().openSheet(null);
    expect(useUI.getState().sheet).toBe("organize");
    useUI.getState().lockSheet(false);
    useUI.getState().openSheet("settings");
    expect(useUI.getState().sheet).toBe("settings");
  });

  it("a finished scan with problems leaves a notice (S3)", () => {
    const base = { phase: "done" as const, done: 1, total: 1, currentPath: null, newItems: 0, needsReview: 0 };
    expect(noticeFor(base)).toBeNull();
    expect(noticeFor({ ...base, unreadable: 2, unreadablePaths: ["a"] })?.unreadable).toBe(2);
    expect(noticeFor({ ...base, vanished: 40, suspiciousVanish: true })?.suspiciousVanish).toBe(true);
    // Files an interrupted organize left under a temporary name are worth a word too.
    expect(noticeFor({ ...base, parked: ["Image/.archivist-x-1.tmp"] })?.parked).toEqual(["Image/.archivist-x-1.tmp"]);
    // Files whose contents couldn't be read get a notice of their own (it reached the store and stopped there).
    expect(noticeFor({ ...base, detailsUnreadable: 3 })?.detailsUnreadable).toBe(3);
    // Files that changed meanwhile only need a rescan (review C21).
    expect(noticeFor({ ...base, changedSinceScan: 2 })?.changedSinceScan).toBe(2);
    expect(changedText(2).title).toBe("2 files changed while Archivist was looking");
    expect(detailsUnreadableText(3).title).toBe("Archivist couldn’t look inside 3 files");
    expect(detailsUnreadableText(1).text).toMatch(/^It is in your library/);
  });

  it("online-only files get a calm notice in plain words", () => {
    expect(onlineOnlyText(42)).toEqual({
      title: "42 files are online-only (Dropbox, OneDrive or iCloud) and weren’t read.",
      text: "Download them to include them. They stay in your cloud as well.",
    });
    expect(onlineOnlyText(1)).toEqual({
      title: "1 file is online-only (Dropbox, OneDrive or iCloud) and wasn’t read.",
      text: "Download it to include it. It stays in your cloud as well.",
    });
    expect(onlineOnlyText(1200).title).toMatch(/^1,200 files are/);
  });

  it("the online-only notice comes back only when the count changes", () => {
    const root = "D:/Comics";
    // A working storage (the test environment's may be a stub).
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
    });
    const done = (onlineOnly: number) => ({
      phase: "done" as const, done: 1, total: 1, currentPath: null, newItems: 0, needsReview: 0,
      onlineOnly, onlineOnlyPaths: onlineOnly ? ["Image/Saga/Saga v02.cbz"] : [],
    });
    expect(noticeFor(done(42), root)?.onlineOnly).toBe(42);
    expect(noticeFor(done(42), root)?.onlineOnlyPaths).toEqual(["Image/Saga/Saga v02.cbz"]);
    dismissOnlineOnly(root, 42);
    expect(noticeFor(done(42), root)).toBeNull();
    // Remembered per library.
    expect(noticeFor(done(42), "D:/Other")?.onlineOnly).toBe(42);
    expect(noticeFor(done(43), root)?.onlineOnly).toBe(43);
    // Once everything is offline, a later batch is news again.
    expect(noticeFor(done(0), root)).toBeNull();
    expect(noticeFor(done(42), root)?.onlineOnly).toBe(42);
    // Other problems still show while the online-only count is dismissed.
    dismissOnlineOnly(root, 42);
    const n = noticeFor({ ...done(42), unreadable: 1, unreadablePaths: ["a"] }, root);
    expect(n?.unreadable).toBe(1);
    expect(n?.onlineOnly).toBe(0);
    vi.unstubAllGlobals();
  });

  it("the Details panel switch is remembered per view mode", () => {
    const s = useUI.getState();
    s.setViewMode("grid");
    s.toggleInspector(false);
    s.setViewMode("list");
    expect(useUI.getState().inspectorOpen).toBe(true);
    useUI.getState().setViewMode("grid");
    expect(useUI.getState().inspectorOpen).toBe(false);
    useUI.getState().toggleInspector(true);
    expect(useUI.getState().inspectorByMode).toEqual({ grid: true, list: true });
  });
});
