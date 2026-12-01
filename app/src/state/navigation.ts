// Back and forward, like a browser: every place the user went to in the open library (a list,
// a tag, a folder, a tag filter, a document tab, a Settings section) is remembered, and the
// mouse's back/forward buttons, Alt+←/→ (⌘[ and ⌘] on macOS) and View › Back/Forward go
// through them.
import { useEffect } from "react";
import { create } from "zustand";
import { toast } from "../ui";
import { useReader, type ContentTarget, type ReaderTarget } from "./reader";
import { isMac, useUI, type ActiveFilter, type View } from "./store";

/** A document tab, by what it shows (its key changes when it is opened again). */
export interface PlaceTab {
  uid: string;
  title: string;
  onlineOnly: boolean;
  content?: ContentTarget;
}

/** Where the user was. */
export interface Place {
  view: View;
  filters: ActiveFilter[];
  /** The item selected there when the user left. */
  selectedUid: string | null;
  /** The document tab shown, or null for the library (Home). */
  tab: PlaceTab | null;
  /** The Settings section shown, or null when Settings was closed. */
  settings: string | null;
}

/** Places remembered at most. */
export const MAX_PLACES = 100;

interface NavStore {
  places: Place[];
  /** The place shown, in `places`. */
  at: number;
}

export const useNavigation = create<NavStore>(() => ({ places: [], at: -1 }));

export const canGoBack = (s: NavStore) => s.at > 0;
export const canGoForward = (s: NavStore) => s.at < s.places.length - 1;

const tabOf = (t: ReaderTarget | null): PlaceTab | null => (t ? { uid: t.uid, title: t.title, onlineOnly: t.onlineOnly, content: t.content } : null);

const sameTab = (a: PlaceTab | null, b: PlaceTab | null) =>
  a === b || (!!a && !!b && (a.content || b.content ? a.content?.hash === b.content?.hash && a.uid === b.uid : a.uid === b.uid));

/** What is on screen now. */
export function here(): Place {
  const s = useUI.getState();
  return {
    view: s.view,
    filters: s.filters,
    selectedUid: s.selectedUid,
    tab: tabOf(useReader.getState().target),
    settings: s.sheet === "settings" ? (s.settingsSection ?? "general") : null,
  };
}

/** Two places are the same one if only the selection differs. */
export function samePlace(a: Place, b: Place): boolean {
  return (
    JSON.stringify(a.view) === JSON.stringify(b.view) &&
    a.filters.map((f) => f.key).join("|") === b.filters.map((f) => f.key).join("|") &&
    sameTab(a.tab, b.tab) &&
    a.settings === b.settings
  );
}

/** Going back or forward right now: what changes is not a new place. */
let moving = false;

/** Note where the user is: a new place (forward history goes), or the same one (its selection is kept). */
export function record() {
  if (moving || !useUI.getState().library) return;
  const now = here();
  const { places, at } = useNavigation.getState();
  const current = places[at];
  if (current && samePlace(current, now)) {
    if (current.selectedUid !== now.selectedUid) {
      const next = [...places];
      next[at] = now;
      useNavigation.setState({ places: next });
    }
    return;
  }
  const next = [...places.slice(0, at + 1), now];
  while (next.length > MAX_PLACES) next.shift();
  useNavigation.setState({ places: next, at: next.length - 1 });
}

/** Show `place`: its view and filters, its document tab (opened again if it was closed), its Settings section. */
function show(place: Place) {
  const ui = useUI.getState();
  moving = true;
  try {
    useUI.setState({
      view: place.view,
      filters: place.filters,
      selectedUid: place.selectedUid,
      selection: [],
      anchorUid: place.selectedUid,
      ...(place.settings ? { sheet: "settings" as const, settingsSection: place.settings } : ui.sheet === "settings" ? { sheet: null } : {}),
    });
    const reader = useReader.getState();
    if (!place.tab) reader.show(null);
    else {
      const open = reader.tabs.find((t) => sameTab(tabOf(t), place.tab));
      if (open) reader.show(open.key);
      else if (place.tab.content) reader.openContent(place.tab.content, place.tab.title);
      else reader.open(place.tab);
    }
  } finally {
    moving = false;
  }
}

/** Go back (-1) or forward (1). False when there is nowhere to go, or now is no time to (files being moved). */
export function navigate(step: -1 | 1): boolean {
  const ui = useUI.getState();
  if (!ui.library || ui.sheetLocked) return false;
  // A dialog over the library (Organize, Quick Look) closes first, like Esc.
  if (ui.sheet && ui.sheet !== "settings") {
    if (step === -1) ui.openSheet(null);
    return step === -1;
  }
  record();
  const { places, at } = useNavigation.getState();
  const to = at + step;
  if (to < 0 || to >= places.length) return false;
  // Unsaved settings stay until they are saved or cancelled.
  if (ui.settingsDirty && !places[to].settings) {
    toast({ title: "Save or cancel your changes to the settings first" });
    return false;
  }
  useNavigation.setState({ at: to });
  show(places[to]);
  return true;
}

export const goBack = () => navigate(-1);
export const goForward = () => navigate(1);

/** Forget the history (another library, or none). */
export function resetNavigation() {
  useNavigation.setState({ places: [], at: -1 });
}

// Note every move. Another library starts a history of its own.
useUI.subscribe((s, prev) => {
  if (s.library?.root !== prev.library?.root || s.library?.session !== prev.library?.session) {
    resetNavigation();
    if (s.library) queueMicrotask(record);
    return;
  }
  if (s.view !== prev.view || s.filters !== prev.filters || s.sheet !== prev.sheet || s.settingsSection !== prev.settingsSection || s.selectedUid !== prev.selectedUid) record();
});
useReader.subscribe((s, prev) => {
  if (s.target !== prev.target) record();
});

/** Is this key press Back (-1) or Forward (1)? Alt+←/→ on Windows and Linux, ⌘[ / ⌘] (or ⌘←/→) on macOS. */
export function navKey(e: Pick<KeyboardEvent, "key" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey">, mac: boolean): -1 | 1 | null {
  if (e.shiftKey || e.ctrlKey) return null;
  if (mac ? e.metaKey && !e.altKey : e.altKey && !e.metaKey) {
    if (e.key === "ArrowLeft" || (mac && e.key === "[")) return -1;
    if (e.key === "ArrowRight" || (mac && e.key === "]")) return 1;
  }
  return null;
}

/** Mouse buttons 4 and 5 (back and forward). */
export const navButton = (button: number): -1 | 1 | null => (button === 3 ? -1 : button === 4 ? 1 : null);

/** Listen for the mouse's back/forward buttons and the Back/Forward keys. Mount once, at the root. */
export function useNavigationInput() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const step = navKey(e, isMac);
      if (step == null) return;
      // In a text field ⌘←/→ moves the caret.
      if (isMac && (e.key === "ArrowLeft" || e.key === "ArrowRight") && isTextField(e.target)) return;
      e.preventDefault();
      navigate(step);
    };
    // The webview would go back through its own history on mouseup: that is not ours.
    const onDown = (e: MouseEvent) => {
      if (navButton(e.button) != null) e.preventDefault();
    };
    const onUp = (e: MouseEvent) => {
      const step = navButton(e.button);
      if (step == null) return;
      e.preventDefault();
      navigate(step);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("mousedown", onDown);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("mouseup", onUp);
    };
  }, []);
}

const isTextField = (t: EventTarget | null) => t instanceof HTMLElement && (t.isContentEditable || t.tagName === "INPUT" || t.tagName === "TEXTAREA");
