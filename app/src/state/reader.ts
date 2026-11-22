// Which item the reader shows (it lies over the library, which stays as it was underneath).
import { create } from "zustand";
import type { ItemSummary, ReadingStatus } from "../api";
import { keys, queryClient } from "../api/queries";
import type { ItemPage } from "../api";
import { useUI } from "./store";

export interface ReaderTarget {
  uid: string;
  title: string;
  onlineOnly: boolean;
}

interface ReaderStore {
  target: ReaderTarget | null;
  open: (item: Pick<ItemSummary, "uid" | "title" | "onlineOnly">) => void;
  close: () => void;
}

export const useReader = create<ReaderStore>((set) => ({
  target: null,
  open: (item) => set({ target: { uid: item.uid, title: item.title, onlineOnly: item.onlineOnly } }),
  close: () => set({ target: null }),
}));

// The reader shows an item of the open library: another library (or none) closes it (F4).
useUI.subscribe((s, prev) => {
  if (s.library?.root !== prev.library?.root || s.library?.session !== prev.library?.session) {
    if (useReader.getState().target) useReader.setState({ target: null });
  }
});

/** Whether an item can be opened in the reader (files it can show, even if they are online only right now). */
export const canRead = (item: Pick<ItemSummary, "readKind"> | null | undefined) => !!item?.readKind;

/**
 * Show what the reader changed in the lists and Details without reloading them (so the grid keeps
 * its scroll position and selection).
 */
export function applyReading(uid: string, change: { reading?: ReadingStatus; progress?: number | null }) {
  const root = useUI.getState().library?.root;
  if (!root) return;
  const patch = <T extends ItemSummary>(it: T): T => (it.uid === uid ? { ...it, ...change } : it);
  queryClient.setQueriesData<{ pages: ItemPage[]; pageParams: unknown[] }>({ queryKey: [...keys.items(root, {}).slice(0, 3)] }, (data) =>
    data?.pages ? { ...data, pages: data.pages.map((p) => ({ ...p, items: p.items.map(patch) })) } : data,
  );
  queryClient.setQueryData<ItemSummary>(keys.item(root, uid), (it) => (it ? patch(it) : it));
}
