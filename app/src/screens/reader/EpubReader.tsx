import type { FoliateView, RelocateDetail, TocItem } from "foliate-js/view.js";
import { BookOpen, ChevronLeft, ChevronRight, List, Minus, Plus } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { api, type ReaderBook, type ReaderPosition } from "../../api";

import { IconButton, Segmented, Spinner } from "../../ui";
import { BottomBar, keyForControl, OptionRow, OptionsPanel, TopBar, useChrome } from "./Chrome";
import { clickZone } from "./nav";
import { epubPrefs, FONT_SIZES, saveEpubPrefs, type EpubPrefs, type EpubTheme } from "./prefs";
import { frameSandbox, transformResource } from "./sanitize";
import { collectMatches, firstMatchFrom, matchKey, offsetOf, rangeAtOffset, stepMatch, type Hit } from "./find";
import { FindBar, type FindStatus } from "./FindBar";

/** Colours of a hit's matches in the book (the current one stronger). */
const HIT = "rgba(255, 196, 0, 0.9)";
const HIT_CURRENT = "rgba(255, 120, 0, 1)";

const THEMES: Record<EpubTheme, { fg: string; bg: string; link: string }> = {
  light: { fg: "#1d1d1f", bg: "#ffffff", link: "#3452c4" },
  sepia: { fg: "#433422", bg: "#f4ecd8", link: "#7a4b12" },
  dark: { fg: "#e6e4df", bg: "#1e1e20", link: "#93a9ff" },
};

const prefersDark = () => typeof window !== "undefined" && !!window.matchMedia?.("(prefers-color-scheme: dark)").matches;

/** The book's look: the chosen theme and text size over the book's own styles. */
function bookCss(prefs: EpubPrefs) {
  const theme = prefs.theme === "auto" ? (prefersDark() ? "dark" : "light") : prefs.theme;
  const t = THEMES[theme];
  return `
    html { color-scheme: ${theme === "dark" ? "dark" : "light"}; font-size: ${prefs.fontSize}% !important; }
    html, body { background: ${t.bg} !important; color: ${t.fg} !important; }
    body * { color: inherit !important; background-color: transparent !important; border-color: currentColor; }
    a, a * { color: ${t.link} !important; }
    p, li, blockquote, dd { line-height: 1.5; }
    img, svg, video { max-width: 100%; height: auto; }
    ::selection { background: ${theme === "dark" ? "rgba(110,140,255,.35)" : "rgba(59,91,208,.22)"}; }
  `;
}

type State = { state: "loading" } | { state: "ready" } | { state: "error"; message: string };

export function EpubReader({ book, hit, onProgress, onClose }: { book: ReaderBook; hit?: Hit; onProgress: (p: ReaderPosition) => void; onClose: () => void }) {
  const hostRef = useRef<HTMLDivElement>(null);
  const viewRef = useRef<FoliateView | null>(null);
  const [state, setState] = useState<State>({ state: "loading" });
  const [prefs, setPrefs] = useState(epubPrefs);
  const [toc, setToc] = useState<TocItem[]>([]);
  const [tocOpen, setTocOpen] = useState(false);
  // A fixed-layout (pre-paginated) book: no text size, since its pages don't reflow.
  const [fixedLayout, setFixedLayout] = useState(false);
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [where, setWhere] = useState<{ fraction: number; chapter?: string; href?: string }>({ fraction: 0 });
  const chrome = useChrome();
  // Re-render when the app switches between light and dark ("Like the app").
  const [, setSchemeTick] = useState(0);
  const prefsRef = useRef(prefs);
  prefsRef.current = prefs;
  const progressRef = useRef(onProgress);
  progressRef.current = onProgress;
  const chromeRef = useRef(chrome);
  chromeRef.current = chrome;

  // A search hit: open at its spine item and offset, and mark its words in that section.
  const hitAt = hit && "spine" in hit.at ? hit.at : null;
  const terms = hit?.highlight ?? [];
  const searched = !!hitAt && (terms.length > 0 || !!hit?.snippet);
  const [find, setFind] = useState<{ status: FindStatus; count: number; current: number }>({ status: terms.length ? "searching" : "done", count: 0, current: 0 });
  const [findOpen, setFindOpen] = useState(() => !!hitAt && (searched || !!hit?.newerVersion));
  const [section, setSection] = useState<number | null>(null);
  // The ranges marked in the hit's section (they live as long as that section's document).
  const marks = useRef<{ ranges: Range[]; current: number }>({ ranges: [], current: 0 });
  const showMatches = findOpen && !!hitAt && section === hitAt.spine && find.count > 0;
  const findRef = useRef<{ showMatches: boolean; step: (dir: 1 | -1) => void }>({ showMatches, step: () => undefined });

  /** Draw the marks (the current one stronger) and, when asked, go to the current one. */
  const drawMarks = useCallback(
    async (go: boolean) => {
      const view = viewRef.current;
      if (!view || !hitAt) return;
      const contents = view.renderer.getContents().find((c) => c.index === hitAt.spine);
      if (!contents) return;
      const { Overlayer } = await import("foliate-js/overlayer.js");
      const { ranges, current } = marks.current;
      ranges.forEach((range, i) => contents.overlayer?.add(`hit-${i}`, range, Overlayer.highlight, { color: i === current ? HIT_CURRENT : HIT }));
      if (go && ranges[current]) await view.renderer.goTo({ index: hitAt.spine, anchor: ranges[current] });
    },
    [hitAt],
  );

  /** Find the hit's words in its section's document (again after the section was loaded anew). */
  const markHits = useCallback(
    async (go: boolean) => {
      const view = viewRef.current;
      if (!view || !hitAt) return;
      const contents = view.renderer.getContents().find((c) => c.index === hitAt.spine);
      if (!contents || !terms.length) {
        setFind({ status: "done", count: 0, current: 0 });
        return;
      }
      const [{ searchMatcher }, { textWalker }] = await Promise.all([import("foliate-js/search.js"), import("foliate-js/text-walker.js")]);
      const { doc } = contents;
      const lang = doc.documentElement.lang || "en";
      const ranges = collectMatches(terms, (term, whole) =>
        Array.from(searchMatcher(textWalker, { defaultLocale: lang, matchCase: false, matchDiacritics: false, matchWholeWords: whole })(doc, term), (m) => m.range),
      );
      const keep = go ? firstMatchFrom(ranges.map((r) => offsetOf(doc, r.startContainer, r.startOffset)), hitAt.offset) : Math.min(marks.current.current, Math.max(0, ranges.length - 1));
      marks.current = { ranges, current: keep };
      setFind({ status: "done", count: ranges.length, current: keep });
      await drawMarks(go);
    },
    // `terms` comes from `hit`, which never changes for an open book.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [hitAt, drawMarks],
  );

  const stepFind = useCallback(
    (dir: 1 | -1) => {
      const { ranges, current } = marks.current;
      if (!ranges.length) return;
      marks.current = { ranges, current: stepMatch(current, ranges.length, dir) };
      setFind((f) => ({ ...f, current: marks.current.current }));
      void drawMarks(true);
    },
    [drawMarks],
  );
  findRef.current = { showMatches, step: stepFind };

  const closeFind = useCallback(() => {
    setFindOpen(false);
    const contents = viewRef.current?.renderer.getContents().find((c) => c.index === hitAt?.spine);
    marks.current.ranges.forEach((_, i) => contents?.overlayer?.remove(`hit-${i}`));
    marks.current = { ranges: [], current: 0 };
    setFind((f) => ({ ...f, count: 0 }));
  }, [hitAt]);

  const next = useCallback(() => viewRef.current?.next(), []);
  const prev = useCallback(() => viewRef.current?.prev(), []);
  const left = useCallback(() => viewRef.current?.goLeft(), []);
  const right = useCallback(() => viewRef.current?.goRight(), []);

  /** Keys, wheel and clicks, from the app's window and from inside the book's frames. */
  const onKey = useCallback(
    (e: KeyboardEvent) => {
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      // In the hit's section, Up / Down (and Enter) move between its matches; Left / Right turn pages.
      const dir = findRef.current.showMatches ? matchKey(e) : null;
      if (dir) {
        e.preventDefault();
        findRef.current.step(dir);
        return;
      }
      switch (e.key) {
        case "ArrowLeft":
          left();
          break;
        case "ArrowRight":
          right();
          break;
        case "ArrowDown":
        case "PageDown":
          next();
          break;
        case "ArrowUp":
        case "PageUp":
          prev();
          break;
        case " ":
          if (e.shiftKey) prev();
          else next();
          break;
        default:
          return;
      }
      e.preventDefault();
    },
    [left, right, next, prev],
  );

  useEffect(() => {
    const onWindowKey = (e: KeyboardEvent) => {
      if (!keyForControl(e)) onKey(e);
    };
    window.addEventListener("keydown", onWindowKey);
    return () => window.removeEventListener("keydown", onWindowKey);
  }, [onKey]);

  // Open the book.
  useEffect(() => {
    let cancelled = false;
    // The book object holds blob URLs of every resource it loaded: released with the reader (F15).
    let opened: { destroy?(): void } | null = null;
    const host = hostRef.current;
    (async () => {
      // Read by foliate when it creates a page's frame (patched in at build time, vite.config.ts).
      (globalThis as { __archivistFrameSandbox?: string }).__archivistFrameSandbox = frameSandbox(navigator.userAgent);
      const { makeBook } = await import("foliate-js/view.js");
      const res = await fetch(api.readerBookUrl(book));
      if (!res.ok) throw new Error((await res.text()) || "The book couldn't be read.");
      const file = new File([await res.blob()], "book.epub", { type: "application/epub+zip" });
      const bookObj = await makeBook(file);
      opened = bookObj;
      if (cancelled) {
        bookObj.destroy?.();
        return;
      }
      // The second lock after the CSP: every resource of the book is cleaned before the
      // renderer sees it, whatever type it claims (F10, see sanitize.ts). The type is set
      // right away: foliate's own listener (after this one) reads it synchronously.
      bookObj.transformTarget?.addEventListener("data", (event) => {
        const detail = (event as CustomEvent<{ data: unknown; type: unknown }>).detail;
        const cleaned = transformResource(detail.data, String(detail.type ?? ""));
        detail.data = cleaned.data;
        detail.type = cleaned.type;
      });
      if (cancelled || !host) return;
      const view = document.createElement("foliate-view") as FoliateView;
      view.className = "reader__epub-view";
      host.append(view);
      viewRef.current = view;
      // Links out of the book are not followed (no network, no other windows).
      view.addEventListener("external-link", (e) => e.preventDefault());
      view.addEventListener("load", (e) => {
        const { doc } = (e as CustomEvent<{ doc: Document }>).detail;
        doc.addEventListener("keydown", (ke) => {
          if (ke.key === "Escape") window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
          else onKey(ke);
        });
        doc.addEventListener("mousemove", () => chromeRef.current.show());
        let lastWheel = 0;
        doc.addEventListener(
          "wheel",
          (we) => {
            if (Math.abs(we.deltaY) < 4) return;
            const now = performance.now();
            if (now - lastWheel < 350) return;
            lastWheel = now;
            if (we.deltaY > 0) next();
            else prev();
          },
          { passive: true },
        );
        doc.addEventListener("click", (ce) => {
          if ((ce.target as Element | null)?.closest?.("a[href]")) return;
          if (doc.getSelection()?.toString()) return;
          const frame = doc.defaultView?.frameElement?.getBoundingClientRect();
          const stage = hostRef.current?.getBoundingClientRect();
          if (!frame || !stage) return;
          const x = frame.left + ce.clientX - stage.left;
          const zone = clickZone(x, stage.width, false);
          if (zone === "controls") chromeRef.current.toggle();
          else if (zone === "next") right();
          else left();
        });
      });
      view.addEventListener("relocate", (e) => {
        const d = (e as CustomEvent<RelocateDetail>).detail;
        const atEnd = !!view.renderer?.atEnd && !!d.section && d.section.current >= d.section.total - 1;
        const finished = d.fraction >= 0.999 || atEnd;
        setWhere({ fraction: d.fraction, chapter: d.tocItem?.label?.trim(), href: d.tocItem?.href });
        if (!cancelled) setSection(d.section?.current ?? null);
        if (d.cfi) progressRef.current({ position: d.cfi, fraction: finished ? 1 : d.fraction, finished });
      });
      await view.open(bookObj);
      // Fixed-layout EPUBs (common for comics) get foliate's fixed-layout renderer:
      // pages are laid out by the book, so there is no reflow, text size or book
      // stylesheet to apply.
      const reflowable = typeof view.renderer.setStyles === "function";
      if (!cancelled) setFixedLayout(!reflowable);
      if (reflowable) {
        view.renderer.setAttribute("flow", "paginated");
        view.renderer.setAttribute("margin", "48px");
        view.renderer.setAttribute("max-inline-size", "720px");
        view.renderer.setStyles(bookCss(prefsRef.current));
      }
      setToc(bookObj.toc ?? []);
      // A search hit opens at its spine item, at the character offset in that document's text.
      const atHit = hitAt && hitAt.spine >= 0 && hitAt.spine < (bookObj.sections?.length ?? 0) ? hitAt : null;
      let marked = false;
      if (atHit) {
        // Coming back to the hit's section loads its document anew: its words are found again.
        view.addEventListener("create-overlay", (e) => {
          if (marked && (e as CustomEvent<{ index: number }>).detail.index === atHit.spine) setTimeout(() => void markHits(false), 0);
        });
        await view.renderer.goTo({ index: atHit.spine, anchor: (doc) => rangeAtOffset(doc, atHit.offset) ?? 0 });
      } else {
        await view.init({ lastLocation: book.position?.startsWith("epubcfi(") ? book.position : null, showTextStart: !book.position });
      }
      if (!cancelled) setState({ state: "ready" });
      if (atHit && !cancelled) {
        await markHits(true);
        marked = true;
      } else if (hitAt && !cancelled) {
        setFind({ status: "done", count: 0, current: 0 });
      }
    })().catch((e) => {
      if (!cancelled) setState({ state: "error", message: String(e).replace(/^Error: /, "") });
    });
    return () => {
      cancelled = true;
      viewRef.current?.close();
      viewRef.current?.remove();
      viewRef.current = null;
      opened?.destroy?.();
    };
  }, [book, onKey, next, prev, left, right, hitAt, markHits]);

  // Theme and text size.
  useEffect(() => {
    viewRef.current?.renderer?.setStyles?.(bookCss(prefs));
    saveEpubPrefs(prefs);
  }, [prefs]);
  useEffect(() => {
    if (prefs.theme !== "auto") return;
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    const update = () => {
      viewRef.current?.renderer?.setStyles?.(bookCss(prefsRef.current));
      setSchemeTick((n) => n + 1);
    };
    mq?.addEventListener("change", update);
    return () => mq?.removeEventListener("change", update);
  }, [prefs.theme]);

  const theme = prefs.theme === "auto" ? (prefersDark() ? "dark" : "light") : prefs.theme;
  const sizeAt = FONT_SIZES.indexOf(prefs.fontSize);
  const percent = `${Math.round(where.fraction * 100)}%`;

  return (
    <div className={["reader__epub", `reader__epub--${theme}`].join(" ")} onMouseMove={chrome.show}>
      <TopBar
        chrome={chrome}
        title={book.title}
        where={where.chapter ? `${where.chapter} · ${percent}` : percent}
        onClose={onClose}
        optionsOpen={optionsOpen}
        onOptions={() => {
          setOptionsOpen((o) => !o);
          chrome.pin("options", !optionsOpen);
        }}
        extra={
          <IconButton
            label={tocOpen ? "Hide contents" : "Contents"}
            icon={<List size={17} />}
            active={tocOpen}
            aria-expanded={tocOpen}
            disabled={!toc.length}
            onClick={() => {
              setTocOpen((o) => !o);
              chrome.pin("toc", !tocOpen);
            }}
          />
        }
      />
      <OptionsPanel
        open={optionsOpen}
        label="View options"
        onClose={() => {
          setOptionsOpen(false);
          chrome.pin("options", false);
        }}
      >
        {!fixedLayout && (
        <OptionRow label="Text size">
          <div className="reader__zoom">
            <IconButton size="sm" label="Smaller text" icon={<Minus size={14} />} disabled={sizeAt <= 0} onClick={() => setPrefs((p) => ({ ...p, fontSize: FONT_SIZES[Math.max(0, sizeAt - 1)] }))} />
            <button type="button" className="reader__zoom-value" onClick={() => setPrefs((p) => ({ ...p, fontSize: 100 }))} title="Back to the normal size">
              {prefs.fontSize}%
            </button>
            <IconButton size="sm" label="Larger text" icon={<Plus size={14} />} disabled={sizeAt >= FONT_SIZES.length - 1} onClick={() => setPrefs((p) => ({ ...p, fontSize: FONT_SIZES[Math.min(FONT_SIZES.length - 1, sizeAt + 1)] }))} />
          </div>
        </OptionRow>
        )}
        <OptionRow label="Page colour">
          <Segmented
            label="Page colour"
            size="sm"
            value={prefs.theme}
            onChange={(v) => setPrefs((p) => ({ ...p, theme: v }))}
            options={[
              { value: "auto", label: "Like the app" },
              { value: "light", label: "Light" },
              { value: "sepia", label: "Sepia" },
              { value: "dark", label: "Dark" },
            ]}
          />
        </OptionRow>
      </OptionsPanel>
      {tocOpen && (
        <nav className="reader__toc" aria-label="Contents">
          <h2>Contents</h2>
          <TocList
            items={toc}
            current={where.href}
            onPick={(href) => {
              viewRef.current?.goTo(href);
              setTocOpen(false);
              chrome.pin("toc", false);
            }}
          />
        </nav>
      )}
      <div ref={hostRef} className="reader__epub-host" aria-label={`${book.title}, ${percent}`} />
      {findOpen && hitAt && state.state === "ready" && (hit?.newerVersion || section === hitAt.spine) && (
        <FindBar
          status={find.status}
          count={section === hitAt.spine ? find.count : 0}
          current={find.current}
          snippet={hit?.snippet}
          newerVersion={hit?.newerVersion}
          searched={searched && section === hitAt.spine}
          onStep={stepFind}
          onClose={closeFind}
        />
      )}
      {state.state === "loading" && (
        <div className="reader__epub-wait" role="status">
          <Spinner size={20} /> Opening the book…
        </div>
      )}
      {state.state === "error" && (
        <div className="reader__epub-wait" role="alert">
          <BookOpen size={22} aria-hidden />
          <p>This book couldn’t be shown. {state.message}</p>
        </div>
      )}
      <BottomBar chrome={chrome}>
        <div className="reader__nav">
          <IconButton label="Previous page" icon={<ChevronLeft size={18} />} onClick={() => left()} />
          <input
            type="range"
            className="reader__scrubber"
            min={0}
            max={1000}
            value={Math.round(where.fraction * 1000)}
            aria-label="Position in the book"
            aria-valuetext={percent}
            onChange={(e) => viewRef.current?.goToFraction(Number(e.target.value) / 1000)}
          />
          <IconButton label="Next page" icon={<ChevronRight size={18} />} onClick={() => right()} />
        </div>
      </BottomBar>
    </div>
  );
}

function TocList({ items, current, onPick }: { items: TocItem[]; current?: string; onPick: (href: string) => void }) {
  return (
    <ol>
      {items.map((item, i) => (
        <li key={`${item.href}-${i}`}>
          <button type="button" className={["reader__toc-item", item.href === current && "is-current"].filter(Boolean).join(" ")} aria-current={item.href === current ? "location" : undefined} onClick={() => onPick(item.href)}>
            {item.label?.trim() || "Untitled"}
          </button>
          {item.subitems?.length ? <TocList items={item.subitems} current={current} onPick={onPick} /> : null}
        </li>
      ))}
    </ol>
  );
}
