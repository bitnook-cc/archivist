// Covers rendered in the background after a scan (`thumbs://ready`). Rows fetched before a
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

/** Listen for generated covers. Mount once, at the root. */
export function useThumbEvents() {
  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    api
      .onThumbsReady((items) => {
        useCovers.getState().add(items);
        // Shows carry their own posters: look again once covers stop coming in.
        const library = useUI.getState().library;
        if (library?.kind !== "tv") return;
        clearTimeout(timer);
        timer = setTimeout(() => void queryClient.invalidateQueries({ queryKey: keys.shows(library.root) }), 400);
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
