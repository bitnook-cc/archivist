// Covers rendered in the background after a scan (`thumbs://ready`). Rows fetched before a
// cover existed have `thumb: null`; this map lets them swap the cover in without refetching.
import { useEffect } from "react";
import { create } from "zustand";
import { api, type ThumbReady } from "../api";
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
    api
      .onThumbsReady((items) => useCovers.getState().add(items))
      .then((u) => (cancelled ? u() : (off = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);
}
