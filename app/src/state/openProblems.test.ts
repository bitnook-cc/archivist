import { afterEach, describe, expect, it } from "vitest";
import type { LibraryInfo } from "../api";
import { warningText } from "../screens/library/ScanBanner";
import { damagedText } from "../screens/welcome/OpenProblemDialog";
import { useToasts } from "../ui";
import { handleOutcome } from "./openFlow";
import { useUI } from "./store";
import { handleTakenOver } from "./useTakenOver";

const lib = (session: number): LibraryInfo => ({ root: "R", name: "Comics", kind: "comics", levels: [], tagLevels: [], template: "", organize: true, types: [], hiddenTypes: [], extensions: [], warnings: [], session });
const backup = { id: "b1", createdAt: "2026-11-20T10:00:00Z", size: 10 };

afterEach(() => {
  useUI.getState().closeLibrary();
  useUI.getState().setOpenProblem(null);
});

describe("problems opening a library, in plain words", () => {
  it("missing records are named as missing, with both ways out", () => {
    const t = damagedText({ kind: "catalog-damaged", wrongLibrary: false, missing: true, backup });
    expect(t.title).toBe("This library’s records are missing");
    expect(t.text).toMatch(/latest backup/);
    expect(t.text).toMatch(/start new, empty records/);
    const none = damagedText({ kind: "catalog-damaged", wrongLibrary: false, missing: true, backup: null });
    expect(none.text).toMatch(/still syncing/);
    expect(damagedText({ kind: "catalog-damaged", wrongLibrary: true, missing: false, backup }).title).toBe("This folder has another library’s records");
  });

  it("another computer during a restore offers “Restore anyway” for that backup", async () => {
    await handleOutcome("R", { kind: "open-elsewhere", host: "STUDIO-PC", since: "2026-11-22T10:00:00Z" }, "b1");
    expect(useUI.getState().openProblem?.restoreId).toBe("b1");
  });

  it("new notes about the library have words, unknown ones stay silent", () => {
    expect(warningText({ kind: "snapshot-failed", detail: "disk full" })?.text).toContain("disk full");
    expect(warningText({ kind: "restore-recovered" })?.title).toBe("A backup restore was interrupted last time");
    expect(warningText({ kind: "from-the-future" } as never)).toBeNull();
  });

  it("a library another computer took over is closed here, calmly", () => {
    useUI.getState().openLibrary(lib(5));
    handleTakenOver({ session: 4, host: "STUDIO-PC" });
    expect(useUI.getState().library).not.toBeNull();
    handleTakenOver({ session: 5, host: "STUDIO-PC" });
    expect(useUI.getState().library).toBeNull();
    const toasts = useToasts.getState().toasts;
    const last = toasts[toasts.length - 1];
    expect(last.title).toBe("This library was opened on STUDIO-PC");
    expect(last.tone).toBeUndefined();
  });
});
