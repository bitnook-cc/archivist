import { Settings2, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { IconButton } from "../../ui";

/**
 * Whether a reading key (arrows, space, page keys) belongs to a control instead: a text field, the
 * scrubber, an option or the contents list, or Space/Enter on a button. The reader itself is a
 * dialog, so the app-wide `isForControl` would ignore every key in it.
 */
export function keyForControl(e: KeyboardEvent): boolean {
  if (e.defaultPrevented) return true;
  const t = e.target instanceof Element ? e.target : null;
  if (t?.closest("input, textarea, select, [contenteditable]:not([contenteditable=false]), [role=radio], [role=menuitem], .reader__options, .reader__toc")) return true;
  if (t?.closest("button") && (e.key === " " || e.key === "Enter")) return true;
  return typeof document !== "undefined" && !!document.querySelector("[role=menu]");
}

/** How long the controls stay after the mouse stops. */
const HIDE_AFTER = 2600;

/**
 * The reader's controls come with the mouse and go when it rests (or the keyboard is used to
 * read), so the page has the window to itself. They stay while pinned (a panel is open, or the
 * pointer or focus is on them).
 */
export function useChrome() {
  const [visible, setVisible] = useState(true);
  const pins = useRef(new Set<string>());
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const schedule = useCallback(() => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => {
      if (!pins.current.size) setVisible(false);
    }, HIDE_AFTER);
  }, []);

  const show = useCallback(() => {
    setVisible(true);
    schedule();
  }, [schedule]);

  const hide = useCallback(() => {
    if (!pins.current.size) setVisible(false);
  }, []);

  const pin = useCallback(
    (why: string, on: boolean) => {
      if (on) pins.current.add(why);
      else pins.current.delete(why);
      if (on) setVisible(true);
      else schedule();
    },
    [schedule],
  );

  const toggle = useCallback(() => {
    setVisible((v) => {
      if (!v) schedule();
      return !v;
    });
  }, [schedule]);

  useEffect(() => {
    schedule();
    return () => {
      if (timer.current) clearTimeout(timer.current);
    };
  }, [schedule]);

  return { visible, show, hide, pin, toggle };
}

export type Chrome = ReturnType<typeof useChrome>;

/** Hover and focus on a bar keep the controls up. */
function pinProps(chrome: Chrome, why: string) {
  return {
    onMouseEnter: () => chrome.pin(why, true),
    onMouseLeave: () => chrome.pin(why, false),
    onFocus: () => chrome.pin(`${why}-focus`, true),
    onBlur: () => chrome.pin(`${why}-focus`, false),
  };
}

/** Title, "12 / 180", options and close, across the top. */
export function TopBar({
  chrome,
  title,
  where,
  onClose,
  optionsOpen,
  onOptions,
  extra,
}: {
  chrome: Chrome;
  title: string;
  where?: string;
  onClose: () => void;
  optionsOpen: boolean;
  onOptions: () => void;
  extra?: ReactNode;
}) {
  return (
    <header className={["reader__bar", "reader__bar--top", !chrome.visible && "is-hidden"].filter(Boolean).join(" ")} {...pinProps(chrome, "top")}>
      <IconButton label="Close" shortcut="Esc" icon={<X size={18} />} onClick={onClose} />
      <h1 className="reader__title" title={title}>
        {title}
      </h1>
      {where && (
        <span className="reader__where" aria-live="polite">
          {where}
        </span>
      )}
      {extra}
      <IconButton label="View options" data-options-toggle icon={<Settings2 size={17} />} active={optionsOpen} aria-expanded={optionsOpen} onClick={onOptions} />
    </header>
  );
}

/** The bottom bar (scrubber, page strip). */
export function BottomBar({ chrome, children }: { chrome: Chrome; children: ReactNode }) {
  return (
    <footer className={["reader__bar", "reader__bar--bottom", !chrome.visible && "is-hidden"].filter(Boolean).join(" ")} {...pinProps(chrome, "bottom")}>
      {children}
    </footer>
  );
}

/** A small panel of view options under the top bar; Esc or a click outside closes it. */
export function OptionsPanel({ open, onClose, children, label }: { open: boolean; onClose: () => void; children: ReactNode; label: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        closeRef.current();
      }
    };
    const onDown = (e: PointerEvent) => {
      const t = e.target as Element | null;
      if (ref.current && t && !ref.current.contains(t) && !t.closest("[data-options-toggle]")) closeRef.current();
    };
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("pointerdown", onDown, true);
    ref.current?.querySelector<HTMLElement>("button, input")?.focus();
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("pointerdown", onDown, true);
    };
  }, [open]);
  if (!open) return null;
  return (
    <div ref={ref} className="reader__options" role="group" aria-label={label}>
      {children}
    </div>
  );
}

export function OptionRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="reader__option">
      <span className="reader__option-label">{label}</span>
      {children}
    </div>
  );
}
