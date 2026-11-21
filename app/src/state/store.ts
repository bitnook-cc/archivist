// UI state + a tiny state-based router.
import { create } from "zustand";
import type { LibraryInfo, ScanProgress, SmartList } from "../api";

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

  openLibrary: (lib: LibraryInfo) => void;
  closeLibrary: () => void;
  setLibrary: (lib: LibraryInfo) => void;
  go: (view: View) => void;
  setViewMode: (m: "grid" | "list") => void;
  toggleInspector: (open?: boolean) => void;
  select: (uid: string | null) => void;
  setSearch: (s: string) => void;
  openSheet: (s: Sheet) => void;
  toggleExpanded: (id: number, value?: boolean) => void;
  setScan: (p: ScanProgress | null) => void;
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

  openLibrary: (library) =>
    set({ library, view: { kind: "list", list: "all" }, selectedUid: null, search: "", expanded: {}, sheet: null, scan: null }),
  closeLibrary: () => set({ library: null, sheet: null, scan: null, selectedUid: null }),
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
  openSheet: (sheet) => set({ sheet }),
  toggleExpanded: (id, value) => set({ expanded: { ...get().expanded, [id]: value ?? !get().expanded[id] } }),
  setScan: (scan) => set({ scan }),
}));

export const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
/** Modifier label for shortcuts: ⌘ on macOS, Ctrl elsewhere. */
export const mod = isMac ? "⌘" : "Ctrl+";
export const fileManager = isMac ? "Finder" : "Explorer";
