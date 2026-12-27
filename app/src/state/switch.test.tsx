import { QueryObserver } from "@tanstack/react-query";
import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

// The real Tauri bridge is replaced by a recorder: what the shell would receive.
const invoked: { cmd: string; args?: Record<string, unknown> }[] = [];
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    invoked.push({ cmd, args });
    return null;
  }),
  convertFileSrc: (p: string) => p,
}));

import { SwitchGuard } from "../App";
import { setBackend, type Backend, type LibraryInfo, type ScanProgress } from "../api";
import { keys, queryClient } from "../api/queries";
import { isCurrent } from "../api/session";
import { tauriBackend } from "../api/tauri";
import { handleOutcome, whileSwitching } from "./openFlow";
import { useReader } from "./reader";
import { useUI } from "./store";
import { handleScanEvent } from "./useScanEvents";

const lib = (root: string, session: number): LibraryInfo => ({
  root,
  name: root,
  kind: "comics",
  levels: ["publisher", "series"],
  tagLevels: [],
  template: "",
  organize: true,
  types: [],
  hiddenTypes: [], extensions: [],
  warnings: [],
  session,
});
const scan = (phase: ScanProgress["phase"], session?: number): ScanProgress => ({
  phase,
  session,
  done: 1,
  total: 2,
  currentPath: null,
  newItems: 0,
  needsReview: 0,
});

afterEach(() => {
  cleanup();
  invoked.length = 0;
  useUI.getState().closeLibrary();
});

// S13: while B replaces A, A is still on screen. Whatever it sends names A's session (the shell
// refuses it once B is open), and B's view ignores events of A.
describe("switching libraries", () => {
  it("every call names the library on screen", async () => {
    useUI.getState().openLibrary(lib("A", 7));
    await tauriBackend.proposalReject([3]);
    await tauriBackend.proposalAcceptAll();
    expect(invoked).toEqual([
      { cmd: "proposal_reject", args: { ids: [3], session: 7 } },
      { cmd: "proposal_accept_all", args: { minConfidence: null, session: 7 } },
    ]);
    useUI.getState().closeLibrary();
    await tauriBackend.libraryRecent();
    expect(invoked[2]).toEqual({ cmd: "library_recent", args: undefined });
  });

  it("events of another opening are ignored", () => {
    useUI.getState().openLibrary(lib("B", 9));
    expect(isCurrent({ session: 9 })).toBe(true);
    expect(isCurrent({ session: 8 })).toBe(false);
    expect(isCurrent({})).toBe(true);
    handleScanEvent(scan("hashing", 8), { at: 0 });
    expect(useUI.getState().scan).toBeNull();
    handleScanEvent(scan("hashing", 9), { at: 0 });
    expect(useUI.getState().scan?.phase).toBe("hashing");
  });

  it("the screen takes no input while another library opens", async () => {
    const { container } = render(
      <SwitchGuard>
        <button type="button">Accept all</button>
      </SwitchGuard>,
    );
    const guard = container.firstElementChild!;
    expect(guard.hasAttribute("inert")).toBe(false);
    let release!: () => void;
    const opening = whileSwitching(() => new Promise<void>((r) => (release = r)));
    await Promise.resolve();
    expect(useUI.getState().switching).toBe(true);
    await vi.waitFor(() => expect(guard.hasAttribute("inert")).toBe(true));
    release();
    await opening;
    expect(useUI.getState().switching).toBe(false);
    await vi.waitFor(() => expect(guard.hasAttribute("inert")).toBe(false));
  });

  // F4: A's queries used to be invalidated (and so fetched again, from B) before A left the screen.
  it("nothing of the old library is fetched from the new one", async () => {
    queryClient.clear();
    const fetched: string[] = [];
    useUI.getState().openLibrary(lib("A", 1));
    // An active query of A, as a mounted screen would have.
    const observer = new QueryObserver(queryClient, {
      queryKey: keys.stats("A"),
      queryFn: async () => {
        fetched.push(useUI.getState().library?.root ?? "none");
        return { all: 1 };
      },
    });
    const unsubscribe = observer.subscribe(() => undefined);
    await vi.waitFor(() => expect(fetched).toEqual(["A"]));
    fetched.length = 0;
    await handleOutcome("B", { kind: "opened", info: lib("B", 2) });
    await new Promise((r) => setTimeout(r, 20));
    unsubscribe();
    expect(fetched).toEqual([]);
    expect(queryClient.getQueryData(keys.stats("A"))).toBeUndefined();
    expect(useUI.getState().library?.session).toBe(2);
  });

  it("the reader closes with its library", () => {
    useUI.getState().openLibrary(lib("A", 1));
    useReader.getState().open({ uid: "u1", title: "Saga", onlineOnly: false });
    useUI.getState().openLibrary(lib("B", 2));
    expect(useReader.getState().target).toBeNull();
  });

  // S16: a restore closes the library; if it can't be opened again the screen must not stay on it.
  it("a library that couldn't be opened again after a restore is closed on screen", async () => {
    setBackend({} as Backend);
    useUI.getState().openLibrary(lib("A", 1));
    expect(await handleOutcome("A", { kind: "closed", message: "The folder is gone." })).toBe(false);
    expect(useUI.getState().library).toBeNull();
    expect(useUI.getState().openProblem).toBeNull();
  });
});
