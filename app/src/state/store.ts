// UI state + a tiny state-based router.
import { create } from "zustand";
import type { ItemSort, LibraryInfo, LookupProgress, OpenOutcome, ReadingStatus, ScanProgress, SmartList } from "../api";
import { setSession } from "../api/session";

/** Opening a library hit something the user can resolve (another computer, a damaged catalog). */
// `restoreId`: the problem came up while restoring that backup ("Restore anyway" then restores it).
export type OpenProblem = { root: string; outcome: Exclude<OpenOutcome, { kind: "opened" } | { kind: "closed" }>; restoreId?: string };

export type View =
  | { kind: "list"; list: SmartList }
  /** A place in the tree: a row's `path` (its values, root first). */
  | { kind: "node"; path: number[] }
  /** A folder of the library on disk ("D&D/5e"): everything with a file under it. */
  | { kind: "folder"; path: string }
  /** The start page of a TV library: its shows. */
  | { kind: "shows" }
  /** The episodes of a show (`Show.key`; "" for videos of no show), or of one season. */
  | { kind: "show"; key: string; name: string; season?: string }
  | { kind: "history" };

/** A tag the item list is filtered by ("Browse by" value or a chip in the Details panel). */
export interface ActiveFilter {
  /** `FacetValue.key`: "t:<tag id>", "d:<decade>", "f:<file type>" or "s:<reading status>". */
  key: string;
  /** The value, e.g. "Horror". */
  label: string;
  /** Tag group id, e.g. "genre". */
  facet: string;
  /** Tag group label, e.g. "Genre". */
  facetLabel: string;
}

export type Sheet = null | "create" | "organize" | "leftovers" | "settings" | "preview";

/** How lists are sorted; remembered per library (on this computer). */
export interface Sort {
  by: ItemSort;
  /** Against the natural direction (titles A–Z, everything else newest or largest first). */
  reverse: boolean;
}
const sortKey = (root: string) => `sort.${root}`;

/** Where a library opens: the shows of a TV library, else all items. */
export const homeView = (library: Pick<LibraryInfo, "kind"> | null): View => (library?.kind === "tv" ? { kind: "shows" } : { kind: "list", list: "all" });

/** What the search box searches: titles (the item list) or the text inside the books. */
export type SearchScope = "titles" | "inside";

export const load = <T,>(key: string, fallback: T): T => {
  try {
    const v = localStorage.getItem(`archivist.${key}`);
    return v ? (JSON.parse(v) as T) : fallback;
  } catch {
    return fallback;
  }
};
export const save = (key: string, v: unknown) => {
  try {
    localStorage.setItem(`archivist.${key}`, JSON.stringify(v));
  } catch {
    /* ignore */
  }
};

interface UIState {
  library: LibraryInfo | null;
  view: View;
  viewMode: "grid" | "list";
  sort: Sort;
  /** The Details panel is shown in the current view mode (see `inspectorByMode`). */
  inspectorOpen: boolean;
  /**
   * Whether the user wants the Details panel, per view mode. When it fits beside the items it is always
   * there (an empty "Nothing selected" panel when nothing is), so selecting never moves anything.
   */
  inspectorByMode: Record<"grid" | "list", boolean>;
  selectedUid: string | null;
  /**
   * Several selected items (Ctrl/⌘-click, Shift-click, Ctrl/⌘+A), in the list's order; empty when one
   * item (`selectedUid`) or none is selected. `selectedUid` is then the one shown in Details.
   */
  selection: string[];
  /** Where a Shift-click range starts. */
  anchorUid: string | null;
  search: string;
  /** Titles (the list filters as you type) or Inside files (searched on Enter). Remembered. */
  searchScope: SearchScope;
  /** The text last searched inside the books (Enter), or "" before the first search. */
  insideQuery: string;
  /** "Inside files": only books with this reading status. */
  insideReading: ReadingStatus | null;
  sheet: Sheet;
  expanded: Record<string, boolean>;
  scan: ScanProgress | null;
  /** Cancel was pressed on the running scan: it is winding down (its terminal event clears this). */
  scanCancelling: boolean;
  /** The library was just created: when its first scan finishes, go straight to review. */
  firstRun: boolean;
  /** The open sheet can't be replaced or closed (e.g. while files are being moved). */
  sheetLocked: boolean;
  /** Something about the last scan the user should know (unreadable files, many files gone). */
  scanNotice: ScanNotice | null;
  openProblem: OpenProblem | null;
  /** Another library is being opened: the one on screen takes no input meanwhile (S13). */
  switching: boolean;
  /** What the last finished scan left out (skip rules, empty files), for Settings › Skipped files. */
  lastSkipped: SkippedCounts | null;
  /** A look-up run in progress. */
  lookup: LookupProgress | null;
  /** How the last look-up run went (shown until dismissed). */
  lookupDone: LookupProgress | null;
  /** The settings section shown (or to show when the settings sheet opens next); null: General. */
  settingsSection: string | null;
  /** The settings sheet has unsaved changes. */
  settingsDirty: boolean;
  /** Settings › Look-ups: the look-up whose login or key to ask for when it opens (then cleared). */
  settingsLookup: string | null;
  /** Tag filters on the current view: values of one group are ORed, groups ANDed. Cleared when the view changes. */
  filters: ActiveFilter[];
  /** Show the library's hidden item types (maps, tokens) in the lists for now. */
  showHiddenTypes: boolean;
  setShowHiddenTypes: (show: boolean) => void;
  /** "Browse by" groups the user collapsed (by group id), remembered. */
  browseCollapsed: Record<string, boolean>;

  openLibrary: (lib: LibraryInfo, opts?: { firstRun?: boolean }) => void;
  closeLibrary: () => void;
  setLibrary: (lib: LibraryInfo) => void;
  go: (view: View) => void;
  setViewMode: (m: "grid" | "list") => void;
  setSort: (s: Sort) => void;
  toggleInspector: (open?: boolean) => void;
  /** Select one item (or none); a multiple selection ends. */
  select: (uid: string | null) => void;
  /** Ctrl/⌘-click: add the item to the selection, or take it out. */
  pickToggle: (uid: string) => void;
  /** Shift-click: select everything from the anchor to `uid`, in `order` (the list's uids). */
  pickRange: (uid: string, order: string[]) => void;
  /** Ctrl/⌘+A: select all of `uids`. */
  selectAll: (uids: string[]) => void;
  setSearch: (s: string) => void;
  setSearchScope: (scope: SearchScope) => void;
  /** Search inside the books for `text` (Enter in the search box). */
  searchInside: (text: string) => void;
  setInsideReading: (r: ReadingStatus | null) => void;
  openSheet: (s: Sheet) => void;
  /** Open the settings sheet at `section` (e.g. "lookups"), optionally at one look-up's login or key. */
  openSettings: (section: string, lookup?: string) => void;
  toggleExpanded: (key: string, value?: boolean) => void;
  setScan: (p: ScanProgress | null) => void;
  setScanCancelling: (cancelling: boolean) => void;
  setFirstRun: (v: boolean) => void;
  lockSheet: (locked: boolean) => void;
  setScanNotice: (n: ScanNotice | null) => void;
  setOpenProblem: (p: OpenProblem | null) => void;
  setSwitching: (v: boolean) => void;
  setLastSkipped: (c: SkippedCounts | null) => void;
  setLookup: (p: LookupProgress | null) => void;
  setLookupDone: (p: LookupProgress | null) => void;
  /** Add the filter, or take it away when it is already on. On History, goes to All items first. */
  toggleFilter: (f: ActiveFilter) => void;
  removeFilter: (key: string) => void;
  clearFilters: () => void;
  toggleBrowseGroup: (id: string) => void;
}

export interface SkippedCounts {
  /** Known files the skip rules now leave out. */
  excluded: number;
  /** Empty files that were ignored. */
  skippedEmpty: number;
}

/** "12 files skipped by your rules, 3 empty files ignored", or null when there is nothing to say. */
export function skippedText(c: SkippedCounts | null): string | null {
  if (!c) return null;
  const parts: string[] = [];
  if (c.excluded) parts.push(`${c.excluded.toLocaleString()} ${c.excluded === 1 ? "file" : "files"} skipped by your rules`);
  if (c.skippedEmpty) parts.push(`${c.skippedEmpty.toLocaleString()} empty ${c.skippedEmpty === 1 ? "file" : "files"} ignored`);
  return parts.length ? parts.join(", ") : null;
}

export interface ScanNotice {
  unreadable: number;
  unreadablePaths: string[];
  detailsUnreadable: number;
  /** The first of those files (up to 50), each with what went wrong. */
  detailsUnreadablePaths: { path: string; reason: string }[];
  /** Files that changed while Archivist was looking at them: scan again. */
  changedSinceScan: number;
  vanished: number;
  suspiciousVanish: boolean;
  /** Additional folders that aren't there now (names). */
  unavailableFolders: string[];
  /** Files an interrupted organize left under a temporary name. */
  parked: string[];
  /** Online-only cloud files that weren't read (0 when the user already dismissed this count). */
  onlineOnly: number;
  /** The first few of those paths. */
  onlineOnlyPaths: string[];
}

const onlineOnlyKey = (root: string) => `archivist.onlineOnly.${root}`;

/** The online-only count the user dismissed for this library, if any. */
function dismissedOnlineOnly(root: string | undefined): number | null {
  if (!root) return null;
  try {
    const v = localStorage.getItem(onlineOnlyKey(root));
    return v == null ? null : Number(v);
  } catch {
    return null;
  }
}

/** Don't nag: the online-only notice comes back only when the count changed since it was dismissed. */
export function dismissOnlineOnly(root: string, count: number) {
  try {
    localStorage.setItem(onlineOnlyKey(root), String(count));
  } catch {
    /* ignore */
  }
}

function forgetOnlineOnly(root: string) {
  try {
    localStorage.removeItem(onlineOnlyKey(root));
  } catch {
    /* ignore */
  }
}

/** "42 files are online-only (Dropbox, OneDrive or iCloud) and weren't read. Download them to include them." */
export function onlineOnlyText(n: number): { title: string; text: string } {
  const one = n === 1;
  return {
    title: `${n.toLocaleString()} ${one ? "file is" : "files are"} online-only (Dropbox, OneDrive or iCloud) and ${one ? "wasn’t" : "weren’t"} read.`,
    text: `Download ${one ? "it" : "them"} to include ${one ? "it" : "them"}. ${one ? "It stays" : "They stay"} in your cloud as well.`,
  };
}

/** Files that changed while Archivist was looking at them (they weren't read). */
export function changedText(n: number): { title: string; text: string } {
  const one = n === 1;
  return {
    title: `${n.toLocaleString()} ${one ? "file" : "files"} changed while Archivist was looking`,
    text: `Scan again to include ${one ? "it" : "them"}.`,
  };
}

/** Files that were scanned but whose contents (title, series, pages…) couldn't be read (S3). */
export function detailsUnreadableText(n: number): { title: string; text: string } {
  const one = n === 1;
  return {
    title: `Archivist couldn’t look inside ${n.toLocaleString()} ${one ? "file" : "files"}`,
    text: `${one ? "It is" : "They are"} in your library and can be organized as usual, but without details from inside ${one ? "it" : "them"}, like the title or page count. ${one ? "It" : "They"} may be damaged or password-protected.`,
  };
}

/** The notice a finished scan deserves, if any. `root` is the library the scan was for. */
export function noticeFor(p: ScanProgress, root?: string): ScanNotice | null {
  const cloud = p.onlineOnly ?? 0;
  // Everything is offline again: a later batch of online-only files deserves a word.
  if (!cloud && root && p.phase === "done") forgetOnlineOnly(root);
  const n: ScanNotice = {
    unreadable: p.unreadable ?? 0,
    unreadablePaths: p.unreadablePaths ?? [],
    detailsUnreadable: p.detailsUnreadable ?? 0,
    detailsUnreadablePaths: p.detailsUnreadablePaths ?? [],
    changedSinceScan: p.changedSinceScan ?? 0,
    vanished: p.vanished ?? 0,
    suspiciousVanish: !!p.suspiciousVanish,
    unavailableFolders: p.unavailableFolders ?? [],
    parked: p.parked ?? [],
    onlineOnly: cloud && dismissedOnlineOnly(root) !== cloud ? cloud : 0,
    onlineOnlyPaths: p.onlineOnlyPaths ?? [],
  };
  return n.unreadable || n.detailsUnreadable || n.changedSinceScan || n.suspiciousVanish || n.unavailableFolders.length || n.parked.length || n.onlineOnly ? n : null;
}

const initialMode = load<"grid" | "list">("viewMode", "grid");
// Older versions kept one switch for both modes.
const initialInspector = load<Record<"grid" | "list", boolean>>("inspectorByMode", (() => {
  const both = load("inspector", true);
  return { grid: both, list: both };
})());

export const useUI = create<UIState>((set, get) => ({
  library: null,
  view: { kind: "list", list: "all" },
  viewMode: initialMode,
  sort: { by: "title", reverse: false },
  inspectorOpen: initialInspector[initialMode],
  inspectorByMode: initialInspector,
  selectedUid: null,
  selection: [],
  anchorUid: null,
  search: "",
  searchScope: load<SearchScope>("searchScope", "titles") === "inside" ? "inside" : "titles",
  insideQuery: "",
  insideReading: null,
  sheet: null,
  expanded: {},
  scan: null,
  scanCancelling: false,
  firstRun: false,
  sheetLocked: false,
  scanNotice: null,
  openProblem: null,
  switching: false,
  lastSkipped: null,
  lookup: null,
  lookupDone: null,
  settingsSection: null,
  settingsDirty: false,
  settingsLookup: null,
  filters: [],
  showHiddenTypes: false,
  setShowHiddenTypes: (showHiddenTypes) => set({ showHiddenTypes }),
  browseCollapsed: load<Record<string, boolean>>("browseCollapsed", {}),

  openLibrary: (library, opts) => {
    set({ showHiddenTypes: false });
    setSession(library.session);
    set({
      library,
      view: homeView(library),
      sort: load<Sort>(sortKey(library.root), { by: "title", reverse: false }),
      selectedUid: null,
      selection: [],
      anchorUid: null,
      search: "",
      insideQuery: "",
      insideReading: null,
      expanded: {},
      sheet: null,
      sheetLocked: false,
      scan: null,
      scanCancelling: false,
      scanNotice: null,
      lastSkipped: null,
      lookup: null,
      lookupDone: null,
      filters: [],
      firstRun: !!opts?.firstRun,
    });
  },
  closeLibrary: () => {
    setSession(null);
    set({ library: null, sheet: null, sheetLocked: false, scan: null, scanCancelling: false, scanNotice: null, selectedUid: null, selection: [], anchorUid: null, firstRun: false, lookup: null, lookupDone: null, filters: [] });
  },
  setLibrary: (library) => {
    setSession(library.session);
    set({ library });
  },
  go: (view) => set({ view, selectedUid: null, selection: [], anchorUid: null, filters: [] }),
  setViewMode: (viewMode) => {
    save("viewMode", viewMode);
    set({ viewMode, inspectorOpen: get().inspectorByMode[viewMode] });
  },
  setSort: (sort) => {
    const root = get().library?.root;
    if (root) save(sortKey(root), sort);
    set({ sort });
  },
  toggleInspector: (open) => {
    const v = open ?? !get().inspectorOpen;
    const inspectorByMode = { ...get().inspectorByMode, [get().viewMode]: v };
    save("inspectorByMode", inspectorByMode);
    set({ inspectorOpen: v, inspectorByMode });
  },
  select: (selectedUid) => set({ selectedUid, selection: [], anchorUid: selectedUid }),
  pickToggle: (uid) => {
    const { selection, selectedUid } = get();
    const current = selection.length ? selection : selectedUid ? [selectedUid] : [];
    const next = current.includes(uid) ? current.filter((u) => u !== uid) : [...current, uid];
    const shown = next.includes(uid) ? uid : (next[next.length - 1] ?? null);
    set({ selection: next.length > 1 ? next : [], selectedUid: shown, anchorUid: uid });
  },
  pickRange: (uid, order) => {
    const anchor = get().anchorUid ?? get().selectedUid;
    const a = anchor ? order.indexOf(anchor) : -1;
    const b = order.indexOf(uid);
    if (a < 0 || b < 0) {
      set({ selectedUid: uid, selection: [], anchorUid: uid });
      return;
    }
    const range = order.slice(Math.min(a, b), Math.max(a, b) + 1);
    set({ selection: range.length > 1 ? range : [], selectedUid: uid });
  },
  selectAll: (uids) => {
    if (!uids.length) return;
    const shown = get().selectedUid && uids.includes(get().selectedUid!) ? get().selectedUid : uids[0];
    set({ selection: uids.length > 1 ? uids : [], selectedUid: shown });
  },
  setSearch: (search) => set({ search }),
  setSearchScope: (searchScope) => {
    save("searchScope", searchScope);
    // Switching to Inside files searches what is typed (if anything) straight away.
    set(searchScope === "inside" ? { searchScope, insideQuery: get().search.trim() } : { searchScope });
  },
  searchInside: (text) => set({ insideQuery: text.trim() }),
  setInsideReading: (insideReading) => set({ insideReading }),
  openSheet: (sheet) => {
    // A locked sheet (files being moved) stays until it unlocks itself (F5).
    if (get().sheetLocked && sheet !== get().sheet) return;
    set({ sheet });
  },
  openSettings: (settingsSection, settingsLookup) => {
    if (get().sheetLocked) return;
    set({ sheet: "settings", settingsSection, settingsLookup: settingsLookup ?? null });
  },
  toggleExpanded: (key, value) => set({ expanded: { ...get().expanded, [key]: value ?? !get().expanded[key] } }),
  // A scan that ended (scan = null) is no longer being cancelled.
  setScan: (scan) => set(scan ? { scan } : { scan: null, scanCancelling: false }),
  setScanCancelling: (scanCancelling) => set({ scanCancelling }),
  setFirstRun: (firstRun) => set({ firstRun }),
  lockSheet: (sheetLocked) => set({ sheetLocked }),
  setScanNotice: (scanNotice) => set({ scanNotice }),
  setOpenProblem: (openProblem) => set({ openProblem }),
  setSwitching: (switching) => set({ switching }),
  setLastSkipped: (lastSkipped) => set({ lastSkipped }),
  setLookup: (lookup) => set({ lookup }),
  setLookupDone: (lookupDone) => set({ lookupDone }),
  toggleFilter: (f) => {
    const { filters, view } = get();
    if (filters.some((x) => x.key === f.key)) {
      set({ filters: filters.filter((x) => x.key !== f.key) });
      return;
    }
    if (view.kind === "history") set({ view: { kind: "list", list: "all" }, selectedUid: null, selection: [], anchorUid: null, filters: [f] });
    else set({ filters: [...filters, f] });
  },
  removeFilter: (key) => set({ filters: get().filters.filter((x) => x.key !== key) }),
  clearFilters: () => set({ filters: [] }),
  toggleBrowseGroup: (id) => {
    const browseCollapsed = { ...get().browseCollapsed, [id]: !get().browseCollapsed[id] };
    save("browseCollapsed", browseCollapsed);
    set({ browseCollapsed });
  },
}));

/** True while a scan (or the sorting after it) runs; review changes wait until it is done. */
export const useBusy = () => useUI((s) => (!!s.scan && !["done", "cancelled", "error"].includes(s.scan.phase)) || !!s.lookup);
export const BUSY_HINT = "Archivist is still sorting your files. This will be available in a moment.";
export const ORGANIZING_HINT = "Archivist is organizing your files right now. Please wait until it's finished.";

export const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
/** Modifier label for shortcuts: ⌘ on macOS, Ctrl elsewhere. */
export const mod = isMac ? "⌘" : "Ctrl+";
