// Look-up runs (`providers://progress`) for the open library: one listener for the whole app,
// synced with `providers_status` whenever a library opens.
import { useEffect } from "react";
import { api, type LookupProgress } from "../api";
import { invalidateLibrary } from "../api/queries";
import { toast } from "../ui";
import { useUI } from "./store";

const TERMINAL = ["done", "cancelled", "error"];
let terminalSeen = 0;

export function handleLookupEvent(p: LookupProgress) {
  const s = useUI.getState();
  if (!s.library) return;
  if (!TERMINAL.includes(p.phase)) {
    s.setLookup(p);
    return;
  }
  terminalSeen++;
  s.setLookup(null);
  void invalidateLibrary();
  if (p.phase === "error") {
    toast({ tone: "error", title: "The look-up didn’t finish", description: p.error, duration: 0 });
    return;
  }
  s.setLookupDone(p);
}

/** Mount once, at the root. */
export function useLookupEvents() {
  const root = useUI((s) => s.library?.root);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    api
      // A new function per subscription: a shared one would be removed by the first cleanup.
      .onProvidersProgress((p) => handleLookupEvent(p))
      .then((u) => (cancelled ? u() : (unlisten = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!root) return;
    const seen = terminalSeen;
    api
      .providersStatus()
      .then((p) => {
        const s = useUI.getState();
        if (s.library?.root !== root || terminalSeen !== seen) return;
        if (p) s.setLookup(p);
      })
      .catch(() => undefined);
  }, [root]);
}
