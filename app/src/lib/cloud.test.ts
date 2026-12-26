import { describe, expect, it } from "vitest";
import type { CloudPlan, CloudProgress } from "../api";
import { bytesOf, confirmText, downloadAllLabel, downloadItemLabel, downloadSomeLabel, freeUpItemLabel, freeUpSomeLabel, inUseText, progressText, resultText, spaceWarning } from "./cloud";

const MB = 1024 ** 2;
const GB = 1024 ** 3;

const plan = (p: Partial<CloudPlan>): CloudPlan => ({
  action: "download",
  files: 1,
  bytes: 240 * MB,
  items: 1,
  freeBytes: 500 * GB,
  inUse: [],
  inUseCount: 0,
  unsupported: 0,
  useFinder: false,
  ...p,
});

const progress = (p: Partial<CloudProgress>): CloudProgress => ({
  action: "download",
  phase: "running",
  filesTotal: 42,
  filesDone: 11,
  bytesTotal: 3.8 * GB,
  bytesDone: 1.1 * GB,
  waiting: [],
  current: null,
  failed: 0,
  failedPaths: [],
  notFinished: 0,
  ...p,
});

describe("button labels", () => {
  it("always show the size", () => {
    expect(downloadItemLabel(240 * MB)).toBe("Download (240 MB)");
    expect(freeUpItemLabel(240 * MB)).toBe("Free up space (240 MB)");
    expect(downloadAllLabel(42, 3.8 * GB)).toBe("Download all 42 files (3.8 GB)");
    expect(downloadAllLabel(1, 12 * MB)).toBe("Download it (12 MB)");
    expect(downloadSomeLabel(12, 860 * MB)).toBe("Download 12 files (860 MB)");
    expect(downloadSomeLabel(1, 860 * MB)).toBe("Download 1 file (860 MB)");
    expect(freeUpSomeLabel(2.1 * GB)).toBe("Free up 2.1 GB");
  });
});

describe("free space", () => {
  it("is mentioned only when the download takes much of it", () => {
    expect(spaceWarning(1 * GB, 500 * GB)).toBeNull();
    expect(spaceWarning(1 * GB, null)).toBeNull();
    expect(spaceWarning(1.5 * GB, 2.1 * GB)).toEqual({ text: "1.5 GB to download, 2.1 GB free on this drive.", tight: false });
    expect(spaceWarning(3.8 * GB, 2.1 * GB)).toEqual({ text: "3.8 GB to download, 2.1 GB free on this drive. There isn’t enough room for all of it.", tight: true });
  });
});

describe("confirmation", () => {
  it("names one item and its size", () => {
    const t = confirmText(plan({}), "Saga v02");
    expect(t.title).toBe("Download “Saga v02”?");
    expect(t.body).toMatch(/^240 MB to download\. Your cloud app brings it to this computer and keeps it here/);
    expect(t.confirm).toBe("Download 240 MB");
    expect(t.warning).toBeNull();
  });

  it("counts files and warns about space", () => {
    const t = confirmText(plan({ files: 42, items: 40, bytes: 3.8 * GB, freeBytes: 2.1 * GB }));
    expect(t.title).toBe("Download 42 files?");
    expect(t.body).toContain("brings them to this computer and keeps them here, so they open without the internet");
    expect(t.warning).toBe("3.8 GB to download, 2.1 GB free on this drive. There isn’t enough room for all of it.");
    expect(t.confirm).toBe("Download 3.8 GB");
  });

  it("says what is left out", () => {
    expect(confirmText(plan({ unsupported: 1 })).note).toBe("1 other file can’t be downloaded from here.");
    expect(confirmText(plan({ unsupported: 3 })).note).toBe("3 other files can’t be downloaded from here.");
  });

  it("freeing up keeps everything", () => {
    const one = confirmText(plan({ action: "free-up", freeBytes: null }), "Saga v01");
    expect(one.title).toBe("Free up 240 MB?");
    expect(one.body).toBe("“Saga v01” will be online-only: it stays in your cloud and in your library, with its place, tags and reading progress. You can download it again any time.");
    expect(one.confirm).toBe("Free up 240 MB");
    const many = confirmText(plan({ action: "free-up", files: 12, items: 12, bytes: 2.1 * GB, freeBytes: null }));
    expect(many.title).toBe("Free up 2.1 GB?");
    expect(many.body).toMatch(/^These 12 files will be online-only: they stay in your cloud/);
    expect(confirmText(plan({ action: "free-up", useFinder: true })).note).toBe("Use “Remove Download” in Finder for files in Dropbox or OneDrive.");
  });

  it("asks once more when something is being read", () => {
    expect(inUseText(plan({ action: "free-up", inUse: ["Saga v01"], inUseCount: 1 }))).toEqual({
      title: "“Saga v01” is being read",
      body: "It will need to download again before you can read on. Your place in it is kept.",
      confirm: "Free up anyway",
    });
    expect(inUseText(plan({ action: "free-up", inUse: ["A", "B", "C"], inUseCount: 3 })).title).toBe("3 items are being read");
  });
});

describe("progress", () => {
  it("reads calmly", () => {
    expect(bytesOf(1.1 * GB, 3.8 * GB)).toBe("1.1 of 3.8 GB");
    expect(bytesOf(860 * MB, 3.8 * GB)).toBe("860 MB of 3.8 GB");
    expect(progressText(progress({}))).toBe("Downloading 12 of 42 files · 1.1 of 3.8 GB");
    expect(progressText(progress({ filesTotal: 1, filesDone: 0, bytesTotal: 240 * MB, bytesDone: 120 * MB }))).toBe("Downloading 1 file · 120 of 240 MB");
    expect(progressText(progress({ action: "free-up", filesDone: 3, filesTotal: 12, bytesDone: 0.5 * GB, bytesTotal: 2.1 * GB }))).toBe("Freeing up space · 3 of 12 files · 512 MB of 2.1 GB");
    expect(progressText(progress({ action: "free-up", filesDone: 0, filesTotal: 1, bytesDone: 0, bytesTotal: 240 * MB }))).toBe("Freeing up space · waiting for your cloud app · 1 file, 240 MB");
  });

  it("ends with what happened", () => {
    expect(resultText(progress({ phase: "done", filesDone: 42 }))).toEqual({ tone: "success", title: "Downloaded 42 files", description: undefined });
    expect(resultText(progress({ phase: "done", filesDone: 41, notFinished: 1 })).description).toBe("1 file is still on the way. Your cloud app will finish it.");
    expect(resultText(progress({ phase: "cancelled", filesDone: 0 })).description).toBe("Nothing was downloaded.");
    expect(resultText(progress({ phase: "cancelled", filesDone: 3 })).description).toBe("3 files were downloaded and stay on this computer.");
    expect(resultText(progress({ action: "free-up", phase: "done", filesDone: 12, bytesDone: 2.1 * GB })).title).toBe("Freed up 2.1 GB");
    expect(resultText(progress({ action: "free-up", phase: "done", filesDone: 2, notFinished: 3 })).description).toBe("Your cloud app hasn’t freed up 3 files yet. It may still do it.");
  });
});
