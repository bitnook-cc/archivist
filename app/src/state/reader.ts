// Which item the reader shows (it lies over the library, which stays as it was underneath).
import { create } from "zustand";
import type { ContentAt, ItemSummary, ReadingStatus } from "../api";
import { keys, queryClient } from "../api/queries";
import type { ItemPage } from "../api";
import { useUI } from "./store";

/** A search hit or a citation to open (indexing design §6.4): a file by its content hash, at a position. */
export interface ContentTarget {
  /** Full content hash (`b3:…`). */
  hash: string;
  at: ContentAt;
  /** The matched words, found again on that page and highlighted. */
  highlight?: string[];
  /** The hit's snippet, shown when the words can't be found on the page. */
  snippet?: string;
  /**
   * The search the hit came from ("Inside books"): the reader asks for the book's other matching
   * pages, to move between them.
   */
  search?: { text: string; uid: string };
}

export interface ReaderTarget {
  /** The item ("" for content opened by hash until it is open). */
  uid: string;
  title: string;
  onlineOnly: boolean;
  /** Opening a file by content hash instead of the item's preferred file. */
  content?: ContentTarget;
  /** Tells two openings of the same thing apart (each one opens afresh). */
  key: string;
}

interface ReaderStore {
  target: ReaderTarget | null;
  open: (item: Pick<ItemSummary, "uid" | "title" | "onlineOnly">) => void;
  /** Open a search hit or a citation: the file of `content.hash`, not the item's preferred one. */
  openContent: (content: ContentTarget, title?: string) => void;
  close: () => void;
}

let opened = 0;

export const useReader = create<ReaderStore>((set) => ({
  target: null,
  open: (item) => set({ target: { uid: item.uid, title: item.title, onlineOnly: item.onlineOnly, key: `item:${item.uid}:${++opened}` } }),
  openContent: (content, title = "") => set({ target: { uid: "", title, onlineOnly: false, content, key: `content:${content.hash}:${++opened}` } }),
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
