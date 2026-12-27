import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type LibraryInfo, type ScanProgress } from "../api";
import { useUI } from "./store";
import { useAutoScan } from "./useAutoScan";

let changed: (e: { session: number }) => void = () => undefined;
const scanStart = vi.fn(async () => undefined);
const running = { phase: "walking" } as ScanProgress;
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

beforeEach(async () => {
  vi.useFakeTimers();
  scanStart.mockReset().mockResolvedValue(undefined);
  setBackend({ scanStart, onFilesChanged: async (cb: typeof changed) => ((changed = cb), () => undefined) } as unknown as Backend);
  useUI.setState({ library: { root: "D:\\M", session: 3 } as LibraryInfo, scan: null, lookup: null, sheet: null, sheetLocked: false, firstRun: false });
  renderHook(() => useAutoScan());
  await pass(0);
});

afterEach(() => {
  cleanup();
  document.body.innerHTML = "";
  useUI.setState({ library: null, scan: null, sheet: null });
  vi.useRealTimers();
});

describe("scanning by itself", () => {
  it("scans once after files changed, marked as automatic", async () => {
    await pass(5000);
    expect(scanStart).not.toHaveBeenCalled();
    changed({ session: 3 });
    await pass(2000);
    expect(scanStart).toHaveBeenCalledTimes(1);
    expect(scanStart).toHaveBeenCalledWith(true);
    await pass(60_000);
    expect(scanStart).toHaveBeenCalledTimes(1);
  });

  it("ignores another library's changes", async () => {
    changed({ session: 2 });
    await pass(10_000);
    expect(scanStart).not.toHaveBeenCalled();
  });

  it("waits while a sheet is open, a scan runs or the user is typing", async () => {
    useUI.setState({ sheet: "settings" });
    changed({ session: 3 });
    await pass(10_000);
    useUI.setState({ sheet: null, scan: running });
    await pass(10_000);
    useUI.setState({ scan: null });
    const field = document.body.appendChild(document.createElement("input"));
    field.focus();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));
    await pass(20_000);
    expect(scanStart).not.toHaveBeenCalled();
    field.blur();
    await pass(2000);
    expect(scanStart).toHaveBeenCalledTimes(1);
  });

  it("leaves a gap between scans, and tries again when the library was busy", async () => {
    scanStart.mockRejectedValueOnce("Archivist is still sorting your files.");
    changed({ session: 3 });
    await pass(3000);
    expect(scanStart).toHaveBeenCalledTimes(1);
    await pass(5000);
    expect(scanStart).toHaveBeenCalledTimes(1);
    await pass(10_000);
    expect(scanStart).toHaveBeenCalledTimes(2);
  });
});
