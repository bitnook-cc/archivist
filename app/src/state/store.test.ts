import { describe, expect, it } from "vitest";
import { noticeFor, useUI } from "./store";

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
  });
});
