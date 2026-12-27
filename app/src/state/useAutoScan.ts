// Files changed while the library is open (`watch.rs`): scan by itself, but only while the
// user isn't in the middle of something, since most changes have to wait during a scan.
import { useEffect } from "react";
import { api } from "../api";
import { useUI } from "./store";

/** Since the last key or click. */
const PAUSE_MS = 2000;
/** A text field with the cursor in it counts as being edited for this long after the last key. */
const EDITING_MS = 30_000;
/** At least this long between two scans, and longer when they take long. */
const GAP_MS = 10_000;

const EDITABLE = "input, textarea, select, [contenteditable=true]";

/** Whether a scan would get in the way now. `idleMs`: since the user last did something. */
export function inTheWay(idleMs: number): boolean {
  const s = useUI.getState();
  if (s.scan || s.lookup || s.sheet || s.sheetLocked || s.switching || s.firstRun) return true;
  if (idleMs < PAUSE_MS) return true;
  if (document.querySelector("[role=dialog], [role=alertdialog], [role=menu]")) return true;
  return idleMs < EDITING_MS && !!document.activeElement?.matches(EDITABLE);
}

/** Mount once, at the root. */
export function useAutoScan() {
  useEffect(() => {
    let stopped = false;
    let unlisten: (() => void) | undefined;
    // The library opening whose files changed since its last scan started.
    let changed: number | null = null;
    let touched = Date.now();
    let started = 0;
    let next = 0;
    const touch = () => (touched = Date.now());
    const events = ["pointerdown", "keydown", "wheel"] as const;
    events.forEach((e) => window.addEventListener(e, touch, { capture: true, passive: true }));

    const timer = setInterval(() => {
      const s = useUI.getState();
      if (started && !s.scan) {
        // Done: rest for longer after a long scan.
        next = Date.now() + Math.max(GAP_MS, 3 * (Date.now() - started));
        started = 0;
      }
      if (changed === null) return;
      if (s.library?.session !== changed) changed = null;
      else if (!started && Date.now() >= next && !inTheWay(Date.now() - touched)) {
        const session = changed;
        changed = null;
        started = Date.now();
        api.scanStart(true).catch((e) => {
          // Busy after all: later. An interrupted organize is the user's to finish first.
          started = 0;
          next = Date.now() + GAP_MS;
          if (!/interrupted/i.test(String(e))) changed ??= session;
        });
      }
    }, 1000);

    api
      .onFilesChanged((e) => {
        if (e.session === useUI.getState().library?.session) changed = e.session;
      })
      .then((u) => (stopped ? u() : (unlisten = u)))
      .catch(() => undefined);
    return () => {
      stopped = true;
      clearInterval(timer);
      events.forEach((e) => window.removeEventListener(e, touch, { capture: true }));
      unlisten?.();
    };
  }, []);
}
