// Which item the reader shows (it lies over the library, which stays as it was underneath).
import { create } from "zustand";
import { api, type ContentAt, type ItemSummary, type ReadingStatus, type ReadingTarget } from "../api";
import { invalidateLibrary, keys, libKey, queryClient } from "../api/queries";
import { toast } from "../ui";
import type { ItemPage } from "../api";
import { load, save, useUI } from "./store";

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
   * The search the hit came from ("Inside files"): the reader asks for the book's other matching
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
  /**
   * Its book is open (it was shown at least once). A tab restored with its library opens its
   * book only when it is first shown.
   */
  loaded: boolean;
}

interface ReaderStore {
  /** Open documents, one tab each, in the order opened. They stay open (and keep their place) while another tab or Home shows. */
  tabs: ReaderTarget[];
  /** The tab shown, by key; null: Home (the library). */
  active: string | null;
  /** The tab shown (`active`'s), or null on Home. */
  target: ReaderTarget | null;
  /** Open an item in a tab (the one it has, if it is open already) and show it. */
  open: (item: Pick<ItemSummary, "uid" | "title" | "onlineOnly">) => void;
  /** Open a search hit or a citation in a new tab: the file of `content.hash`, not the item's preferred one. */
  openContent: (content: ContentTarget, title?: string) => void;
  /** Close a tab (the one shown when no key is given). Closing the one shown goes Home. */
  close: (key?: string) => void;
  /** Show a tab, or Home (null). */
  show: (key: string | null) => void;
  /** Close every tab (another library opened). */
  reset: () => void;
}

/** Tabs open at most; opening another closes the oldest one. */
export const MAX_TABS = 6;

let opened = 0;

/** Where a library's open tabs are kept (this computer, by library folder). */
const tabsKey = (root: string) => `tabs.${root}`;

/** What is kept of a tab: enough to open it again. */
type SavedTab = Pick<ReaderTarget, "uid" | "title" | "onlineOnly" | "content">;

/** Keep the open library's tabs, to open them again with it. */
function persist() {
  const root = useUI.getState().library?.root;
  if (!root) return;
  const tabs: SavedTab[] = useReader.getState().tabs.map(({ uid, title, onlineOnly, content }) => ({ uid, title, onlineOnly, content }));
  save(tabsKey(root), tabs);
}

/** The tabs kept for the library at `root`, as tabs whose books open when first shown. */
function restored(root: string): ReaderTarget[] {
  const saved = load<unknown>(tabsKey(root), []);
  if (!Array.isArray(saved)) return [];
  return (saved as SavedTab[])
    .filter((t) => t && typeof t.uid === "string" && typeof t.title === "string" && (!!t.uid || !!t.content?.hash))
    .slice(-MAX_TABS)
    .map((t) => ({
      uid: t.uid,
      title: t.title,
      onlineOnly: !!t.onlineOnly,
      content: t.content,
      key: t.content ? `content:${t.content.hash}:${++opened}` : `item:${t.uid}:${++opened}`,
      loaded: false,
    }));
}

function withTab(tabs: ReaderTarget[], tab: ReaderTarget) {
  const next = [...tabs, tab];
  while (next.length > MAX_TABS) next.splice(0, 1);
  return { tabs: next, active: tab.key, target: tab };
}

/** `tabs` with `key` marked as shown (its book opens). */
const markLoaded = (tabs: ReaderTarget[], key: string | null) => (key && tabs.some((t) => t.key === key && !t.loaded) ? tabs.map((t) => (t.key === key ? { ...t, loaded: true } : t)) : tabs);

export const useReader = create<ReaderStore>((set, get) => ({
  tabs: [],
  active: null,
  target: null,
  open: (item) => {
    const open = get().tabs.find((t) => !t.content && t.uid === item.uid);
    if (open) get().show(open.key);
    else set(withTab(get().tabs, { uid: item.uid, title: item.title, onlineOnly: item.onlineOnly, key: `item:${item.uid}:${++opened}`, loaded: true }));
    persist();
  },
  openContent: (content, title = "") => {
    set(withTab(get().tabs, { uid: "", title, onlineOnly: false, content, key: `content:${content.hash}:${++opened}`, loaded: true }));
    persist();
  },
  close: (key) => {
    const { tabs, active } = get();
    const gone = key ?? active;
    if (!gone) return;
    const rest = tabs.filter((t) => t.key !== gone);
    if (gone === active) set({ tabs: rest, active: null, target: null });
    else set({ tabs: rest });
    persist();
  },
  show: (key) => {
    const tabs = markLoaded(get().tabs, key);
    set({ tabs, active: key, target: tabs.find((t) => t.key === key) ?? null });
  },
  reset: () => set({ tabs: [], active: null, target: null }),
}));

/** Name a tab once its title is known (content opened by hash). */
export function titleTab(key: string, title: string) {
  const { tabs, target } = useReader.getState();
  if (!title || !tabs.some((t) => t.key === key && t.title !== title)) return;
  const next = tabs.map((t) => (t.key === key ? { ...t, title } : t));
  useReader.setState({ tabs: next, target: target?.key === key ? (next.find((t) => t.key === key) ?? null) : target });
  persist();
}

// The reader shows items of the open library: another library (or none) closes its tabs (F4),
// and the tabs that library had open last time come back, on the library (Home).
useUI.subscribe((s, prev) => {
  if (s.library?.root !== prev.library?.root || s.library?.session !== prev.library?.session) {
    useReader.setState({ tabs: s.library ? restored(s.library.root) : [], active: null, target: null });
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
  let marked = false;
  const patch = <T extends ItemSummary>(it: T): T => {
    if (it.uid !== uid) return it;
    if (change.reading && change.reading !== it.reading) marked = true;
    return { ...it, ...change };
  };
  queryClient.setQueriesData<{ pages: ItemPage[]; pageParams: unknown[] }>({ queryKey: [...keys.items(root, {}).slice(0, 3)] }, (data) =>
    data?.pages ? { ...data, pages: data.pages.map((p) => ({ ...p, items: p.items.map(patch) })) } : data,
  );
  queryClient.setQueryData<ItemSummary>(keys.item(root, uid), (it) => (it ? patch(it) : it));
  if (marked) refreshCounts(root);
}

/** What counts reading statuses: the shows and "Browse by". */
function refreshCounts(root: string) {
  void queryClient.invalidateQueries({ queryKey: keys.shows(root) });
  void queryClient.invalidateQueries({ queryKey: [...libKey(root), "facetCounts"] });
}

/** Mark several items (or a show, or a season) at once; `what` names them in the message ("4 items"). */
export async function markReading(target: ReadingTarget, reading: ReadingStatus, what: string, word: string) {
  try {
    await api.itemsSetReading(target, reading);
    toast({ tone: "success", title: `Marked ${what} as “${word}”` });
  } catch (e) {
    toast({ tone: "error", title: "Couldn’t save that", description: String(e) });
  }
  void invalidateLibrary();
}

/** The listed items among `uids` (what the app has loaded of them). */
export function loadedItems(uids: string[]): ItemSummary[] {
  const root = useUI.getState().library?.root;
  if (!root) return [];
  const want = new Set(uids);
  const found = new Map<string, ItemSummary>();
  for (const [, data] of queryClient.getQueriesData<{ pages: ItemPage[] }>({ queryKey: [...keys.items(root, {}).slice(0, 3)] }))
    for (const page of data?.pages ?? []) for (const it of page.items) if (want.has(it.uid)) found.set(it.uid, it);
  return [...found.values()];
}
