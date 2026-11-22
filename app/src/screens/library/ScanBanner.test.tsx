import { QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type LibraryInfo, type ScanProgress } from "../../api";
import { queryClient } from "../../api/queries";
import { setSession } from "../../api/session";
import { handleScanEvent } from "../../state/useScanEvents";
import { useUI } from "../../state/store";
import { TooltipProvider } from "../../ui";
import { ScanBanner } from "./ScanBanner";

const library = { root: "D:\\Libraries\\Comics", name: "Comics", kind: "comics", session: 3, warnings: [] } as unknown as LibraryInfo;
const hashing: ScanProgress = { session: 3, phase: "hashing", done: 120, total: 5000, currentPath: "a.cbz", newItems: 0, needsReview: 0 } as ScanProgress;

/** A backend whose `scanCancel` is `scanCancel` and whose other calls answer nothing. */
function backend(scanCancel: () => Promise<void>) {
  const quiet = async () => null;
  return new Proxy({} as Backend, {
    get: (_, key) => (key === "scanCancel" ? scanCancel : key === "then" ? undefined : quiet),
  });
}

function show() {
  return render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <ScanBanner />
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  queryClient.clear();
  useUI.setState({ library, scan: hashing, scanCancelling: false, firstRun: true });
  setSession(3);
});

afterEach(() => {
  cleanup();
  useUI.setState({ library: null, scan: null, scanCancelling: false, firstRun: false });
  setSession(null);
});

describe("Cancelling a scan", () => {
  it("says so at once, before the scan has stopped, and ends with what was found", async () => {
    // The shell answers at once, but the scan winds down a little later.
    const scanCancel = vi.fn(async () => undefined);
    setBackend(backend(scanCancel));
    show();
    expect(screen.getByText("Reading files… 120 of 5,000")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(scanCancel).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Stopping the scan…")).toBeTruthy();
    const button = screen.getByRole("button", { name: "Cancelling…" }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    // A second click does nothing.
    fireEvent.click(button);
    expect(scanCancel).toHaveBeenCalledTimes(1);

    // Progress still trickling in does not bring back the old label.
    act(() => handleScanEvent({ ...hashing, done: 130 }, { at: Date.now() }));
    expect(screen.getByText("Stopping the scan…")).toBeTruthy();

    // The terminal event ends it: no banner, nothing left "cancelling", first run over.
    act(() => handleScanEvent({ ...hashing, phase: "cancelled", newItems: 42 }, { at: 0 }));
    expect(screen.queryByText("Stopping the scan…")).toBeNull();
    expect(useUI.getState().scan).toBeNull();
    expect(useUI.getState().scanCancelling).toBe(false);
    expect(useUI.getState().firstRun).toBe(false);
  });

  it("offers Cancel again when the request fails", async () => {
    const scanCancel = vi.fn(async () => {
      throw new Error("No library is open");
    });
    setBackend(backend(scanCancel));
    show();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect((screen.getByRole("button", { name: "Cancel" }) as HTMLButtonElement).disabled).toBe(false));
    expect(useUI.getState().scanCancelling).toBe(false);
  });

  it("is forgotten when another library opens", () => {
    useUI.setState({ scanCancelling: true });
    useUI.getState().openLibrary({ ...library, session: 4 } as LibraryInfo);
    expect(useUI.getState().scanCancelling).toBe(false);
  });
});

describe("Files Archivist couldn't look inside", () => {
  it("lists them with what went wrong, and shows each one in its folder", async () => {
    const revealPath = vi.fn(async () => undefined);
    const quiet = async () => null;
    setBackend(new Proxy({} as Backend, { get: (_, key) => (key === "revealPath" ? revealPath : key === "then" ? undefined : quiet) }));
    useUI.setState({ scan: null, firstRun: false });
    show();
    act(() =>
      handleScanEvent(
        {
          ...hashing,
          phase: "done",
          done: 5000,
          detailsUnreadable: 2,
          detailsUnreadablePaths: [
            { path: "Image/Paper Girls/Paper Girls 001.cbz", reason: "not a ZIP archive (damaged?)" },
            { path: "Downloads/Locked.pdf", reason: "the PDF needs a password" },
          ],
        },
        { at: 0 },
      ),
    );
    expect(await screen.findByText("Archivist couldn’t look inside 2 files")).toBeTruthy();
    fireEvent.click(screen.getByText("Show the files"));
    expect(screen.getByText("the PDF needs a password")).toBeTruthy();
    fireEvent.click(screen.getAllByRole("button", { name: "Show in folder" })[1]);
    expect(revealPath).toHaveBeenCalledWith("Downloads/Locked.pdf");
  });
});
