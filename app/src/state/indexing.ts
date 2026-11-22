// Search inside files (docs/indexing.md §2.1): the background reading of the books' text for the
// open library. One listener for the whole app (`index://progress`), synced with `index_status`
// when a library opens; the one-time prompt is checked after each finished scan.
import { useQuery } from "@tanstack/react-query";
import { useEffect } from "react";
import { create } from "zustand";
import { api, type IndexProgress } from "../api";
import { libKey, queryClient } from "../api/queries";
import { isCurrent } from "../api/session";
import { toast } from "../ui";
import { useUI } from "./store";

interface IndexState {
  /** The running pass of the open library (null when none runs). */
  progress: IndexProgress | null;
  /** Show the one-time "Also make the text of your books searchable?" prompt. */
  prompt: boolean;
  setProgress: (p: IndexProgress | null) => void;
  setPrompt: (v: boolean) => void;
}

export const useIndexing = create<IndexState>((set) => ({
  progress: null,
  prompt: false,
  setProgress: (progress) => set({ progress }),
  setPrompt: (prompt) => set({ prompt }),
}));

// Another library: its progress and prompt are not this one's.
useUI.subscribe((s, prev) => {
  if (s.library?.root !== prev.library?.root) useIndexing.setState({ progress: null, prompt: false });
});

export const indexKeys = {
  overview: (root: string) => [...libKey(root), "index"] as const,
  list: ["indexes"] as const,
};

/** Settings › Search inside files for the open library. */
export function useIndexOverview(enabled = true) {
  const root = useUI((s) => s.library?.root ?? "");
  return useQuery({ queryKey: indexKeys.overview(root), queryFn: () => api.indexOverview(), enabled: enabled && !!root, staleTime: 5_000 });
}

/** Every search index on this computer. */
export function useIndexList(enabled = true) {
  return useQuery({ queryKey: indexKeys.list, queryFn: () => api.indexesList(), enabled });
}

/** Refresh what Settings shows about indexes. */
export function invalidateIndexes() {
  void queryClient.invalidateQueries({ queryKey: ["lib"], predicate: (q) => q.queryKey.includes("index") });
  void queryClient.invalidateQueries({ queryKey: indexKeys.list });
}

const TERMINAL = ["done", "error"];

export function handleIndexEvent(p: IndexProgress) {
  const ui = useUI.getState();
  if (!ui.library || !isCurrent(p)) return;
  const s = useIndexing.getState();
  if (!TERMINAL.includes(p.phase)) {
    s.setProgress(p);
    return;
  }
  s.setProgress(null);
  invalidateIndexes();
  if (p.phase === "error") toast({ tone: "error", title: "Reading the text of your books stopped", description: p.error ?? undefined });
}

/** After a finished scan: is the one-time prompt due for this library? */
export async function checkIndexPrompt() {
  const root = useUI.getState().library?.root;
  if (!root) return;
  try {
    const o = await api.indexOverview();
    if (useUI.getState().library?.root === root) useIndexing.getState().setPrompt(o.prompt);
  } catch {
    /* the prompt is a nicety */
  }
}

/** "1,240 of 14,800 pages" */
export function pagesText(done: number, total: number) {
  return `${done.toLocaleString()} of ${Math.max(total, done).toLocaleString()} ${total === 1 ? "page" : "pages"}`;
}

/** "About 14,800 pages in 312 files · up to 100 MB and roughly 20 minutes" pieces. */
export function minutesText(minutes: number) {
  if (minutes < 60) return `${Math.max(1, minutes)} ${minutes === 1 ? "minute" : "minutes"}`;
  const hours = Math.round(minutes / 6) / 10;
  return `${hours.toLocaleString()} ${hours === 1 ? "hour" : "hours"}`;
}

/** Mount once, at the root. */
export function useIndexEvents() {
  const root = useUI((s) => s.library?.root);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    api
      .onIndexProgress((p) => handleIndexEvent(p))
      .then((u) => (cancelled ? u() : (unlisten = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  // Catch up with a pass that started before we listened.
  useEffect(() => {
    if (!root) return;
    api
      .indexStatus()
      .then((p) => {
        if (p && useUI.getState().library?.root === root && !TERMINAL.includes(p.phase)) useIndexing.getState().setProgress(p);
      })
      .catch(() => undefined);
  }, [root]);
}
