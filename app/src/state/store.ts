// UI state + a tiny state-based router.
import { create } from "zustand";
import type { LibraryInfo, LookupProgress, OpenOutcome, ScanProgress, SmartList } from "../api";

/** Opening a library hit something the user can resolve (another computer, a damaged catalog). */
export type OpenProblem = { root: string; outcome: Exclude<OpenOutcome, { kind: "opened" }> };

export type View =
  | { kind: "list"; list: SmartList }
  | { kind: "node"; id: number }
  | { kind: "history" };

export type Sheet = null | "create" | "organize" | "settings" | "preview";

const load = <T,>(key: string, fallback: T): T => {
  try {
    const v = localStorage.getItem(`archivist.${key}`);
    return v ? (JSON.parse(v) as T) : fallback;
  } catch {
    return fallback;
  }
};
const save = (key: string, v: unknown) => {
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
  inspectorOpen: boolean;
  selectedUid: string | null;
  search: string;
  sheet: Sheet;
  expanded: Record<number, boolean>;
  scan: ScanProgress | null;
  /** The library was just created: when its first scan finishes, go straight to review. */
  firstRun: boolean;
  /** The open sheet can't be replaced or closed (e.g. while files are being moved). */
  sheetLocked: boolean;
  /** Something about the last scan the user should know (unreadable files, many files gone). */
  scanNotice: ScanNotice | null;
  openProblem: OpenProblem | null;
  /** What the last finished scan left out (skip rules, empty files), for Settings › Skipped files. */
  lastSkipped: SkippedCounts | null;
  /** A look-up run in progress. */
  lookup: LookupProgress | null;
  /** How the last look-up run went (shown until dismissed). */
  lookupDone: LookupProgress | null;
  /** The settings section to show when the settings sheet opens next (then cleared). */
  settingsSection: string | null;
  /** Settings › Look-ups: the look-up whose login or key to ask for when it opens (then cleared). */
  settingsLookup: string | null;

  openLibrary: (lib: LibraryInfo, opts?: { firstRun?: boolean }) => void;
  closeLibrary: () => void;
  setLibrary: (lib: LibraryInfo) => void;
  go: (view: View) => void;
  setViewMode: (m: "grid" | "list") => void;
  toggleInspector: (open?: boolean) => void;
  select: (uid: string | null) => void;
  setSearch: (s: string) => void;
  openSheet: (s: Sheet) => void;
  /** Open the settings sheet at `section` (e.g. "lookups"), optionally at one look-up's login or key. */
  openSettings: (section: string, lookup?: string) => void;
  toggleExpanded: (id: number, value?: boolean) => void;
  setScan: (p: ScanProgress | null) => void;
  setFirstRun: (v: boolean) => void;
  lockSheet: (locked: boolean) => void;
  setScanNotice: (n: ScanNotice | null) => void;
  setOpenProblem: (p: OpenProblem | null) => void;
  setLastSkipped: (c: SkippedCounts | null) => void;
  setLookup: (p: LookupProgress | null) => void;
  setLookupDone: (p: LookupProgress | null) => void;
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
  vanished: number;
  suspiciousVanish: boolean;
  /** Files an interrupted organize left under a temporary name. */
  parked: string[];
}

/** The notice a finished scan deserves, if any. */
export function noticeFor(p: ScanProgress): ScanNotice | null {
  const n: ScanNotice = {
    unreadable: p.unreadable ?? 0,
    unreadablePaths: p.unreadablePaths ?? [],
    detailsUnreadable: p.detailsUnreadable ?? 0,
    vanished: p.vanished ?? 0,
    suspiciousVanish: !!p.suspiciousVanish,
    parked: p.parked ?? [],
  };
  return n.unreadable || n.suspiciousVanish || n.parked.length ? n : null;
}

export const useUI = create<UIState>((set, get) => ({
  library: null,
  view: { kind: "list", list: "all" },
  viewMode: load("viewMode", "grid"),
  inspectorOpen: load("inspector", true),
  selectedUid: null,
  search: "",
  sheet: null,
  expanded: {},
  scan: null,
  firstRun: false,
  sheetLocked: false,
  scanNotice: null,
  openProblem: null,
  lastSkipped: null,
  lookup: null,
  lookupDone: null,
  settingsSection: null,
  settingsLookup: null,

  openLibrary: (library, opts) =>
    set({
      library,
      view: { kind: "list", list: "all" },
      selectedUid: null,
      search: "",
      expanded: {},
      sheet: null,
      sheetLocked: false,
      scan: null,
      scanNotice: null,
      lastSkipped: null,
      lookup: null,
      lookupDone: null,
      firstRun: !!opts?.firstRun,
    }),
  closeLibrary: () => set({ library: null, sheet: null, sheetLocked: false, scan: null, scanNotice: null, selectedUid: null, firstRun: false, lookup: null, lookupDone: null }),
  setLibrary: (library) => set({ library }),
  go: (view) => set({ view, selectedUid: null }),
  setViewMode: (viewMode) => {
    save("viewMode", viewMode);
    set({ viewMode });
  },
  toggleInspector: (open) => {
    const v = open ?? !get().inspectorOpen;
    save("inspector", v);
    set({ inspectorOpen: v });
  },
  select: (selectedUid) => set({ selectedUid }),
  setSearch: (search) => set({ search }),
  openSheet: (sheet) => {
    // A locked sheet (files being moved) stays until it unlocks itself (F5).
    if (get().sheetLocked && sheet !== get().sheet) return;
    set({ sheet });
  },
  openSettings: (settingsSection, settingsLookup) => {
    if (get().sheetLocked) return;
    set({ sheet: "settings", settingsSection, settingsLookup: settingsLookup ?? null });
  },
  toggleExpanded: (id, value) => set({ expanded: { ...get().expanded, [id]: value ?? !get().expanded[id] } }),
  setScan: (scan) => set({ scan }),
  setFirstRun: (firstRun) => set({ firstRun }),
  lockSheet: (sheetLocked) => set({ sheetLocked }),
  setScanNotice: (scanNotice) => set({ scanNotice }),
  setOpenProblem: (openProblem) => set({ openProblem }),
  setLastSkipped: (lastSkipped) => set({ lastSkipped }),
  setLookup: (lookup) => set({ lookup }),
  setLookupDone: (lookupDone) => set({ lookupDone }),
}));

/** True while a scan (or the sorting after it) runs; review changes wait until it is done. */
export const useBusy = () => useUI((s) => (!!s.scan && !["done", "cancelled", "error"].includes(s.scan.phase)) || !!s.lookup);
export const BUSY_HINT = "Archivist is still sorting your files. This will be available in a moment.";
export const ORGANIZING_HINT = "Archivist is organizing your files right now. Please wait until it's finished.";

export const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
/** Modifier label for shortcuts: ⌘ on macOS, Ctrl elsewhere. */
export const mod = isMac ? "⌘" : "Ctrl+";
export const fileManager = isMac ? "Finder" : "Explorer";
