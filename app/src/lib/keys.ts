// Window-level shortcuts (Enter accepts, Space previews…) must never fire for a key press that
// belongs to a control, an open menu or a dialog (F1).

const CONTROLS = [
  "button",
  "a[href]",
  "input",
  "textarea",
  "select",
  "[contenteditable]:not([contenteditable=false])",
  "[role=menu]",
  "[role=menuitem]",
  "[role=menuitemcheckbox]",
  "[role=menuitemradio]",
  "[role=listbox]",
  "[role=option]",
  "[role=dialog]",
  "[role=alertdialog]",
  "[role=tab]",
  "[role=radio]",
  "[role=checkbox]",
  "[role=switch]",
].join(", ");

/**
 * True when a window-level shortcut should ignore this key event. With `buttons: false`, a
 * focused plain button does not count (for keys a button has no use for, like arrows).
 */
export function isForControl(e: Pick<KeyboardEvent, "defaultPrevented" | "target">, opts: { buttons?: boolean } = {}): boolean {
  if (e.defaultPrevented) return true;
  const t = e.target;
  if (t instanceof Element) {
    const hit = t.closest(CONTROLS);
    if (hit && !(opts.buttons === false && hit.matches("button:not([role])"))) return true;
  }
  // While a menu is open the keyboard is its own, wherever focus is.
  return typeof document !== "undefined" && !!document.querySelector("[role=menu]");
}
