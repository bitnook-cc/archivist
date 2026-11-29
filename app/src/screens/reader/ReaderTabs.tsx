import { BookOpen, Library, X } from "lucide-react";
import { useEffect } from "react";
import { useReader } from "../../state/reader";

/** Height of the tab strip, also the reader's top offset (`--tabs-h`). */
const STRIP = "36px";

/**
 * The open documents as tabs at the top of the window, with the library first ("Library", Home).
 * A document stays open, with its place, while another tab shows. Ctrl+Tab / Ctrl+Shift+Tab move
 * between tabs, Ctrl+W closes the one shown. Hidden while nothing is open.
 */
export function ReaderTabs() {
  const tabs = useReader((s) => s.tabs);
  const active = useReader((s) => s.active);
  const show = useReader((s) => s.show);
  const close = useReader((s) => s.close);

  useEffect(() => {
    document.documentElement.style.setProperty("--tabs-h", tabs.length ? STRIP : "0px");
    return () => document.documentElement.style.setProperty("--tabs-h", "0px");
  }, [tabs.length]);

  useEffect(() => {
    if (!tabs.length) return;
    const onKey = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
      if (e.key === "Tab") {
        const order = [null, ...tabs.map((t) => t.key)];
        const at = order.indexOf(active);
        const next = order[(at + (e.shiftKey ? -1 : 1) + order.length) % order.length];
        e.preventDefault();
        show(next);
      } else if (e.key.toLowerCase() === "w" && active) {
        e.preventDefault();
        close(active);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [tabs, active, show, close]);

  if (!tabs.length) return null;
  return (
    <div className="reader-tabs" role="tablist" aria-label="Open documents">
      <button
        type="button"
        role="tab"
        aria-selected={active === null}
        className={["reader-tab", "reader-tab--home", active === null && "is-active"].filter(Boolean).join(" ")}
        onClick={() => show(null)}
        title="Back to the library"
      >
        <Library size={14} aria-hidden />
        <span>Library</span>
      </button>
      {tabs.map((t) => (
        <div key={t.key} className={["reader-tab", t.key === active && "is-active"].filter(Boolean).join(" ")}>
          <button type="button" role="tab" aria-selected={t.key === active} className="reader-tab__open" onClick={() => show(t.key)} title={t.title}>
            <BookOpen size={13} aria-hidden />
            <span className="reader-tab__title">{t.title || "Opening…"}</span>
          </button>
          <button type="button" className="reader-tab__close" aria-label={`Close ${t.title || "this document"}`} title="Close" onClick={() => close(t.key)}>
            <X size={12} />
          </button>
        </div>
      ))}
    </div>
  );
}
