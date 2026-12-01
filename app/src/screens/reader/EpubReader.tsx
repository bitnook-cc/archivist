import type { FoliateView, RelocateDetail, TocItem } from "foliate-js/view.js";
import { BookOpen, ChevronLeft, ChevronRight, List, Minus, Plus } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, type ReaderBook, type ReaderPosition } from "../../api";

import { IconButton, Segmented, Spinner } from "../../ui";
import { BottomBar, keyForControl, OptionRow, OptionsPanel, TopBar, useChrome } from "./Chrome";
import { clickZone } from "./nav";
import { epubPrefs, FONT_SIZES, saveEpubPrefs, type EpubPrefs, type EpubTheme } from "./prefs";
import { frameSandbox, transformResource } from "./sanitize";
import { addPlaces, bookFindMessage, bookMatch, bookMatchText, cleanTerms, collectMatches, firstMatchFrom, hitChapters, matchKey, offsetOf, rangeAtOffset, stepMatch, type BookFind, type Hit, type HitPage } from "./find";
import { navKey } from "../../state/navigation";
import { isMac } from "../../state/store";
import { BookFindBar, FindBar, type FindStatus } from "./FindBar";
import { useActiveRef } from "./active";

/** Colours of a hit's matches in the book (the current one stronger). */
const HIT = "rgba(255, 196, 0, 0.9)";
const HIT_CURRENT = "rgba(255, 120, 0, 1)";

const THEMES: Record<EpubTheme, { fg: string; bg: string; link: string }> = {
  light: { fg: "#1d1d1f", bg: "#ffffff", link: "#3452c4" },
  sepia: { fg: "#433422", bg: "#f4ecd8", link: "#7a4b12" },
  dark: { fg: "#e6e4df", bg: "#1e1e20", link: "#93a9ff" },
};

const prefersDark = () => typeof window !== "undefined" && !!window.matchMedia?.("(prefers-color-scheme: dark)").matches;

/** Names of the CSS highlights a fixed-layout page's matches are painted with. */
const HL = "archivist-hit";
const HL_CURRENT = "archivist-hit-current";

type HighlightWindow = Window & {
  Highlight?: new (...ranges: Range[]) => unknown;
  CSS?: { highlights?: Map<string, unknown> };
  CSSStyleSheet?: typeof CSSStyleSheet;
};

/**
 * Fixed-layout pages have no overlayer in foliate: their matches are painted with the CSS Custom
 * Highlight API inside each page's frame instead (nothing in the page is changed). Returns false
 * where the engine lacks it (the find bar then shows the snippet).
 */
function paintHighlights(docs: Document[], ranges: Range[], current: number): boolean {
  let painted = false;
  for (const doc of docs) {
    try {
      const win = doc.defaultView as HighlightWindow | null;
      const registry = win?.CSS?.highlights;
      if (!win?.Highlight || !registry) continue;
      const mine = ranges.map((r, i) => [r, i] as const).filter(([r]) => r.startContainer.ownerDocument === doc);
      registry.set(HL, new win.Highlight(...mine.filter(([, i]) => i !== current).map(([r]) => r)));
      registry.set(HL_CURRENT, new win.Highlight(...mine.filter(([, i]) => i === current).map(([r]) => r)));
      const marked = doc as Document & { __archivistHits?: boolean };
      if (!marked.__archivistHits && win.CSSStyleSheet) {
        const sheet = new win.CSSStyleSheet();
        sheet.replaceSync(`::highlight(${HL}) { background-color: ${HIT}; } ::highlight(${HL_CURRENT}) { background-color: ${HIT_CURRENT}; }`);
        doc.adoptedStyleSheets = [...doc.adoptedStyleSheets, sheet];
        marked.__archivistHits = true;
      }
      painted = true;
    } catch {
      // A frame we can't reach: nothing painted there.
    }
  }
  return painted;
}

function clearHighlights(docs: Document[]) {
  for (const doc of docs) {
    try {
      const registry = (doc.defaultView as HighlightWindow | null)?.CSS?.highlights;
      registry?.delete(HL);
      registry?.delete(HL_CURRENT);
    } catch {
      // Gone already.
    }
  }
}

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
  // Tabs not shown keep their book open but take no keys.
  const shownRef = useActiveRef();
  // Re-render when the app switches between light and dark ("Like the app").
  const [, setSchemeTick] = useState(0);
  const prefsRef = useRef(prefs);
  prefsRef.current = prefs;
  const progressRef = useRef(onProgress);
  progressRef.current = onProgress;
  const chromeRef = useRef(chrome);
  chromeRef.current = chrome;

  // A search hit: open at its spine item and offset, and mark its words in that chapter (spine
  // document). From "Inside books" the book's other matching places follow (`hit.pages`): the
  // reader moves between the chapters that have them.
  const initialAt = useMemo(() => (hit && "spine" in hit.at ? hit.at : null), [hit]);
  const [active, setActive] = useState<HitPage | null>(() => (hit && initialAt ? { at: initialAt, highlight: hit.highlight, snippet: hit.snippet } : null));
  const activeRef = useRef(active);
  activeRef.current = active;
  const hitAt = active && "spine" in active.at ? active.at : null;
  const terms = active?.highlight ?? [];
  const searched = !!hitAt && (terms.length > 0 || !!active?.snippet);
  const [find, setFind] = useState<{ status: FindStatus; count: number; current: number }>({ status: terms.length ? "searching" : "done", count: 0, current: 0 });
  const [findOpen, setFindOpen] = useState(() => !!initialAt && (searched || !!hit?.newerVersion));
  const [section, setSection] = useState<number | null>(null);
  const sectionRef = useRef(section);
  sectionRef.current = section;
  // The ranges marked in the active chapter (they live as long as that chapter's document).
  const marks = useRef<{ spine: number; ranges: Range[]; current: number; fixed: boolean }>({ spine: -1, ranges: [], current: 0, fixed: false });
  const marked = useRef(false);
  // The reader's own find (Ctrl+F): the words searched chapter by chapter, whether or not the book
  // was indexed. `findFocus` is null while its field is closed.
  const [findText, setFindText] = useState("");
  const [findFocus, setFindFocus] = useState<number | null>(null);
  const [bookFind, setBookFind] = useState<BookFind | null>(null);
  const findRun = useRef(0);
  const bookRef = useRef<FoliateView["book"] | null>(null);
  const matchingPlaces = bookFind ? bookFind.pages : hit?.pages;
  const chapters = useMemo(() => hitChapters(matchingPlaces), [matchingPlaces]);
  const showMatches = findOpen && !!hitAt && section === hitAt.spine && find.count > 0;
  const findRef = useRef<{ active: boolean; step: (dir: 1 | -1) => void }>({ active: showMatches, step: () => undefined });

  /** The documents of chapter `spine` on screen: a reflowable book's section, or a fixed-layout spread's pages. */
  const docsOf = useCallback((spine: number): { docs: Document[]; fixed: boolean; overlayer?: { add: (...a: never[]) => void; remove: (key: string) => void } } => {
    const view = viewRef.current;
    if (!view) return { docs: [], fixed: false };
    const fixed = typeof view.renderer.setStyles !== "function";
    const contents = view.renderer.getContents();
    if (fixed) return { docs: contents.map((c) => c.doc).filter(Boolean), fixed };
    const found = contents.find((c) => c.index === spine);
    return found ? { docs: [found.doc], fixed, overlayer: found.overlayer as never } : { docs: [], fixed };
  }, []);

  /** Take the marks off (the chapter may be gone already). */
  const clearMarks = useCallback(() => {
    const { spine, ranges, fixed } = marks.current;
    const { docs, overlayer } = docsOf(spine);
    if (fixed) clearHighlights(docs);
    else ranges.forEach((_, i) => overlayer?.remove(`hit-${i}`));
    marks.current = { spine: -1, ranges: [], current: 0, fixed: false };
  }, [docsOf]);

  /** Draw the marks (the current one stronger) and, when asked, go to the current one. */
  const drawMarks = useCallback(
    async (go: boolean) => {
      const view = viewRef.current;
      const { spine, ranges, current, fixed } = marks.current;
      if (!view || spine < 0) return;
      const { docs, overlayer } = docsOf(spine);
      if (fixed) {
        paintHighlights(docs, ranges, current);
        return;
      }
      if (!overlayer) return;
      const { Overlayer } = await import("foliate-js/overlayer.js");
      ranges.forEach((range, i) => (overlayer as unknown as { add: (k: string, r: Range, d: unknown, o: object) => void }).add(`hit-${i}`, range, Overlayer.highlight, { color: i === current ? HIT_CURRENT : HIT }));
      if (go && ranges[current]) await view.renderer.goTo({ index: spine, anchor: ranges[current] });
    },
    [docsOf],
  );

  /**
   * Find the active place's words in its chapter's document (again after the chapter was loaded
   * anew) and mark them. `go`: show the first match at or after the place (the last one with
   * `fromEnd`); otherwise keep the current one.
   */
  const markHits = useCallback(
    async (go: boolean, fromEnd = false) => {
      const place = activeRef.current;
      if (!viewRef.current || !place || !("spine" in place.at)) return;
      const at = place.at;
      const { docs, fixed } = docsOf(at.spine);
      if (!docs.length || !place.highlight.length) {
        setFind({ status: "done", count: 0, current: 0 });
        return;
      }
      const [{ searchMatcher }, { textWalker }] = await Promise.all([import("foliate-js/search.js"), import("foliate-js/text-walker.js")]);
      const ranges = docs.flatMap((doc) => {
        const lang = doc.documentElement?.lang || "en";
        return collectMatches(place.highlight, (term, whole) =>
          Array.from(searchMatcher(textWalker, { defaultLocale: lang, matchCase: false, matchDiacritics: false, matchWholeWords: whole })(doc, term), (m) => m.range),
        );
      });
      if (activeRef.current !== place) return; // moved on meanwhile
      let keep: number;
      if (!go) keep = Math.min(marks.current.current, Math.max(0, ranges.length - 1));
      else if (fromEnd) keep = Math.max(0, ranges.length - 1);
      else if (fixed) keep = 0;
      else keep = firstMatchFrom(ranges.map((r) => offsetOf(docs[0], r.startContainer, r.startOffset)), at.offset);
      // A fixed-layout engine without CSS highlights can't show them: the snippet shows instead.
      const shown = !fixed || ranges.length === 0 || paintHighlights(docs, [], -1);
      marks.current = { spine: at.spine, ranges: shown ? ranges : [], current: keep, fixed };
      setFind({ status: "done", count: shown ? ranges.length : 0, current: keep });
      await drawMarks(go);
    },
    [docsOf, drawMarks],
  );

  const stepFind = useCallback(
    (dir: 1 | -1) => {
      const m = marks.current;
      if (!m.ranges.length) return;
      marks.current = { ...m, current: stepMatch(m.current, m.ranges.length, dir) };
      setFind((f) => ({ ...f, current: marks.current.current }));
      void drawMarks(true);
    },
    [drawMarks],
  );

  /** Go to the book's next (or previous) chapter with matches from the one on screen; false at the end. */
  const stepChapter = useCallback(
    (dir: 1 | -1, fromEnd = false) => {
      const view = viewRef.current;
      const here = sectionRef.current ?? (activeRef.current && "spine" in activeRef.current.at ? activeRef.current.at.spine : -1);
      // The reader's own find goes round the book: after the last match, the first.
      const round = bookFind && chapters.length ? chapters[dir > 0 ? 0 : chapters.length - 1] : undefined;
      const target = (dir > 0 ? chapters.find((c) => c.spine > here) : [...chapters].reverse().find((c) => c.spine < here)) ?? (round && round.spine !== here ? round : undefined);
      if (!view || !target || !("spine" in target.page.at)) return false;
      const { spine, offset } = target.page.at;
      clearMarks();
      activeRef.current = target.page;
      setActive(target.page);
      setFind({ status: target.page.highlight.length ? "searching" : "done", count: 0, current: 0 });
      setFindOpen(true);
      void view.renderer
        .goTo({ index: spine, anchor: (doc: Document) => rangeAtOffset(doc, offset) ?? 0 })
        .then(() => markHits(true, fromEnd))
        .catch(() => setFind({ status: "failed", count: 0, current: 0 }));
      return true;
    },
    [chapters, clearMarks, markHits, bookFind],
  );

  /** Show matching place `p` (its chapter) and mark its words there. */
  const showFound = useCallback(
    (p: HitPage) => {
      const view = viewRef.current;
      if (!view || !("spine" in p.at)) return;
      const { spine, offset } = p.at;
      clearMarks();
      activeRef.current = p;
      setActive(p);
      setFind({ status: p.highlight.length ? "searching" : "done", count: 0, current: 0 });
      setFindOpen(true);
      void view.renderer
        .goTo({ index: spine, anchor: (doc: Document) => rangeAtOffset(doc, offset) ?? 0 })
        .then(() => {
          marked.current = true;
          return markHits(true);
        })
        .catch(() => setFind({ status: "failed", count: 0, current: 0 }));
    },
    [clearMarks, markHits],
  );

  /**
   * Search every chapter for `text` (Enter in the find field): from the chapter on screen to the
   * end, then round from the start. The first match found is shown at once; the count grows as the
   * search goes on.
   */
  const findInBook = useCallback(
    async (text: string) => {
      const run = ++findRun.current;
      const terms = cleanTerms([text]);
      const sections = bookRef.current?.sections ?? [];
      if (!terms.length || !sections.length) {
        setBookFind(null);
        return;
      }
      const total = sections.length;
      const from = Math.min(Math.max(0, sectionRef.current ?? 0), total - 1);
      let found: HitPage[] = [];
      let shown = false;
      setBookFind({ terms, pages: [], done: 0, total, searching: true, failed: false });
      try {
        const [{ searchMatcher }, { textWalker }] = await Promise.all([import("foliate-js/search.js"), import("foliate-js/text-walker.js")]);
        for (let n = 0; n < total; n++) {
          const i = (from + n) % total;
          let doc: Document | undefined;
          try {
            doc = await sections[i].createDocument?.();
          } catch {
            doc = undefined; // a chapter that can't be read is passed over
          }
          if (findRun.current !== run) return;
          let place: HitPage | null = null;
          if (doc?.body) {
            const lang = doc.documentElement?.lang || "en";
            const ranges = collectMatches(terms, (term, whole) =>
              Array.from(searchMatcher(textWalker, { defaultLocale: lang, matchCase: false, matchDiacritics: false, matchWholeWords: whole })(doc, term), (m) => m.range),
            );
            if (ranges.length) {
              place = { at: { spine: i, offset: offsetOf(doc, ranges[0].startContainer, ranges[0].startOffset) }, highlight: terms, matches: ranges.length };
              found = addPlaces(found, [place]);
            }
          }
          setBookFind({ terms, pages: found, done: n + 1, total, searching: n < total - 1, failed: false });
          if (!shown && place) {
            shown = true;
            showFound(place);
          }
          // Let the page draw between chapters.
          await new Promise((r) => setTimeout(r, 0));
        }
      } catch {
        if (findRun.current === run) setBookFind({ terms, pages: found, done: 0, total, searching: false, failed: true });
      }
    },
    [showFound],
  );

  /** Up / Down through the chapter's matches, then on to the next chapter with matches. */
  const stepThrough = useCallback(
    (dir: 1 | -1) => {
      const { current, ranges } = marks.current;
      const inside = showMatches && (dir > 0 ? current < ranges.length - 1 : current > 0);
      if (inside || (!stepChapter(dir, dir < 0) && showMatches)) stepFind(dir);
    },
    [showMatches, stepChapter, stepFind],
  );
  findRef.current = { active: showMatches || (findOpen && chapters.length > 1), step: stepThrough };

  const closeFind = useCallback(() => {
    setFindOpen(false);
    clearMarks();
    setFind((f) => ({ ...f, count: 0 }));
  }, [clearMarks]);

  const closeBookFind = useCallback(() => {
    findRun.current++;
    setFindFocus(null);
    setBookFind(null);
    closeFind();
    activeRef.current = null;
    setActive(null);
  }, [closeFind]);
  const openBookFind = useCallback(() => {
    setFindFocus((n) => (n ?? 0) + 1);
    setFindOpen(true);
  }, []);
  const openFindRef = useRef(openBookFind);
  openFindRef.current = openBookFind;
  const closeFindRef = useRef<(() => void) | null>(null);
  closeFindRef.current = findFocus != null ? closeBookFind : null;

  /** Enter in the find field: search for new words, or go on to the next (Shift: previous) match. */
  const submitFind = (dir: 1 | -1) => {
    const terms = cleanTerms([findText]);
    if (bookFind && terms.join(" ").toLowerCase() === bookFind.terms.join(" ").toLowerCase()) stepThrough(dir);
    else void findInBook(findText);
  };

  const next = useCallback(() => viewRef.current?.next(), []);
  const prev = useCallback(() => viewRef.current?.prev(), []);
  const left = useCallback(() => viewRef.current?.goLeft(), []);
  const right = useCallback(() => viewRef.current?.goRight(), []);

  /** Keys, wheel and clicks, from the app's window and from inside the book's frames. */
  const onKey = useCallback(
    (e: KeyboardEvent) => {
      // Ctrl/⌘+F: find in this book (also from View › Find).
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "f") {
        e.preventDefault();
        openFindRef.current();
        return;
      }
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      // In the hit's section, Up / Down (and Enter) move between its matches; Left / Right turn pages.
      const dir = findRef.current.active ? matchKey(e) : null;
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
      if (!shownRef.current) return;
      // Esc closes the find first (then the reader).
      if (e.key === "Escape" && closeFindRef.current && !e.defaultPrevented) {
        e.preventDefault();
        closeFindRef.current();
        return;
      }
      if (!keyForControl(e)) onKey(e);
    };
    window.addEventListener("keydown", onWindowKey);
    return () => window.removeEventListener("keydown", onWindowKey);
  }, [onKey, shownRef]);

  // Open the book.
  useEffect(() => {
    let cancelled = false;
    // The book object holds blob URLs of every resource it loaded: released with the reader (F15).
    let opened: { destroy?(): void } | null = null;
    const host = hostRef.current;
    (async () => {
      // Read by foliate when it creates a page's frame (patched in at build time, vite.config.ts).
      (globalThis as { __archivistFrameSandbox?: string }).__archivistFrameSandbox = frameSandbox(navigator.userAgent);
      // The book's files are read one at a time as they are needed, never the whole file.
      // view.js defines the <foliate-view> element the book is shown in.
      const [{ EPUB }, loader] = await Promise.all([import("foliate-js/epub.js"), api.readerEpubLoader(book), import("foliate-js/view.js")]);
      if (cancelled) return;
      const bookObj = await new EPUB(loader).init();
      opened = bookObj;
      bookRef.current = bookObj;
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
          if (ke.key === "Escape" && closeFindRef.current) closeFindRef.current();
          else if (ke.key === "Escape") window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
          // Back and Forward work from inside the book too (state/navigation.ts).
          else if (navKey(ke, isMac)) {
            ke.preventDefault();
            window.dispatchEvent(new KeyboardEvent("keydown", { key: ke.key, altKey: ke.altKey, metaKey: ke.metaKey }));
          } else onKey(ke);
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
      const atHit = initialAt && initialAt.spine >= 0 && initialAt.spine < (bookObj.sections?.length ?? 0) ? initialAt : null;
      marked.current = false;
      // Coming back to the active chapter loads its document anew: its words are found again.
      view.addEventListener("create-overlay", (e) => {
        const place = activeRef.current;
        if (marked.current && place && "spine" in place.at && (e as CustomEvent<{ index: number }>).detail.index === place.at.spine) setTimeout(() => void markHits(false), 0);
      });
      if (atHit) {
        await view.renderer.goTo({ index: atHit.spine, anchor: (doc) => rangeAtOffset(doc, atHit.offset) ?? 0 });
      } else {
        await view.init({ lastLocation: book.position?.startsWith("epubcfi(") ? book.position : null, showTextStart: !book.position });
      }
      if (!cancelled) setState({ state: "ready" });
      if (atHit && !cancelled) {
        await markHits(true);
        marked.current = true;
      } else if (initialAt && !cancelled) {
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
  }, [book, onKey, next, prev, left, right, initialAt, markHits]);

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
      {findFocus != null && state.state === "ready" ? (
        <BookFindBar
          value={findText}
          onChange={setFindText}
          onSubmit={submitFind}
          focus={findFocus}
          count={bookMatchText(bookMatch(bookFind?.pages ?? [], hitAt && section === hitAt.spine && find.status === "done" ? hitAt.spine : null, find.current))}
          message={bookFindMessage(bookFind, "chapter")}
          onStep={bookFind?.pages.length ? stepThrough : null}
          onClose={closeBookFind}
        />
      ) : findOpen && hitAt && state.state === "ready" && (hit?.newerVersion || section === hitAt.spine || chapters.length > 1) && (
        <FindBar
          status={find.status}
          count={section === hitAt.spine ? find.count : 0}
          current={find.current}
          snippet={active?.snippet}
          newerVersion={hit?.newerVersion}
          searched={searched && section === hitAt.spine}
          onStep={stepFind}
          onClose={closeFind}
          pages={{
            index: chapters.findIndex((c) => c.spine === section),
            count: chapters.length,
            hasPrev: chapters.some((c) => section != null && c.spine < section),
            hasNext: chapters.some((c) => section == null || c.spine > section),
            onStep: (dir) => void stepChapter(dir),
            unit: "chapter",
          }}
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
