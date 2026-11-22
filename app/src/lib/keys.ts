// Window-level shortcuts (Enter accepts, Space previews…) must never fire for a key press that
// belongs to a control, an open menu or a dialog (F1).

const CONTROLS = [
  "button",
  "a[href]",
  "input",
  "textarea",
  "select",
  // A disclosure ("Show them" in a notice) opens on Enter and Space.
  "summary",
  "details",
  "[contenteditable]:not([contenteditable=false])",
  "[role=menu]",
  "[role=menuitem]",
  "[role=menuitemcheckbox]",
  "[role=menuitemradio]",
  "[role=dialog]",
  "[role=alertdialog]",
  "[role=tab]",
  "[role=radio]",
  "[role=checkbox]",
  "[role=switch]",
].join(", ");

/** Lists (the library's grid and table): they only own the keys a listbox moves with. */
const LISTS = "[role=listbox], [role=option]";
const LIST_KEYS = new Set(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown"]);

/**
 * True when a window-level shortcut should ignore this key event. With `buttons: false`, a
 * focused plain button does not count (for keys a button has no use for, like arrows). In a
 * list only the keys a listbox moves with count, so Space (preview) and Enter still reach the
 * window from the library's grid and table.
 */
export function isForControl(e: Pick<KeyboardEvent, "defaultPrevented" | "target"> & { key?: string }, opts: { buttons?: boolean } = {}): boolean {
  if (e.defaultPrevented) return true;
  const t = e.target;
  if (t instanceof Element) {
    const hit = t.closest(CONTROLS);
    if (hit && !(opts.buttons === false && hit.matches("button:not([role])"))) return true;
    if (t.closest(LISTS) && (e.key === undefined || LIST_KEYS.has(e.key))) return true;
  }
  // While a menu is open the keyboard is its own, wherever focus is.
  return typeof document !== "undefined" && !!document.querySelector("[role=menu]");
}
