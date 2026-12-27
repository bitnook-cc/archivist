// Covers rendered in the background after a scan, or downloaded by a look-up (`thumbs://ready`). Rows fetched before a
// cover existed have `thumb: null`; this map lets them swap the cover in without refetching.
import { useEffect } from "react";
import { create } from "zustand";
import { api, type ThumbReady } from "../api";
import { keys, queryClient } from "../api/queries";
import { useUI } from "./store";

interface CoverState {
  byUid: Record<string, ThumbReady>;
  add: (items: ThumbReady[]) => void;
  clear: () => void;
}

export const useCovers = create<CoverState>((set, get) => ({
  byUid: {},
  add: (items) => {
    if (!items.length) return;
    const byUid = { ...get().byUid };
    for (const t of items) byUid[t.uid] = t;
    set({ byUid });
  },
  clear: () => set({ byUid: {} }),
}));

// Covers belong to the open library.
useUI.subscribe((s, prev) => {
  if (s.library?.root !== prev.library?.root) useCovers.getState().clear();
});

/** While covers keep coming in, the list of shows is asked for again at most this often. */
const SHOWS_EVERY = 1500;

/** Listen for new covers. Mount once, at the root. */
export function useThumbEvents() {
  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    api
      .onThumbsReady((items) => {
        useCovers.getState().add(items);
        // Shows carry their own posters: look again now and then, also while covers keep coming in
        // (a look-up brings them for minutes).
        const library = useUI.getState().library;
        if (library?.kind !== "tv") return;
        timer ??= setTimeout(() => {
          timer = undefined;
          void queryClient.invalidateQueries({ queryKey: keys.shows(library.root) });
        }, SHOWS_EVERY);
      })
      .then((u) => (cancelled ? u() : (off = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      clearTimeout(timer);
      off?.();
    };
  }, []);
}
