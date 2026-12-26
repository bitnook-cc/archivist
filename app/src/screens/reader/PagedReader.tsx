import { ChevronLeft, ChevronRight, GalleryHorizontal, List, Minus, Plus, RotateCw } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { api, type OutlineItem, type PageMatch, type ReaderBook, type ReaderPosition } from "../../api";

import { Button, IconButton, Segmented } from "../../ui";
import { BottomBar, keyForControl, OptionRow, OptionsPanel, TopBar, useChrome } from "./Chrome";
import { clickZone, displayOrder, keyMove, pageFromPosition, progressAt, renderWidth, step, viewOf, views, zoomStep, type Fit, type Layout, type Move } from "./nav";
import { pagedPrefs, savePagedPrefs } from "./prefs";
import { useUI } from "../../state/store";
import { OpenElsewhere } from "./Reader";
import { addPlaces, bookFindMessage, bookMatch, bookMatchText, cleanTerms, matchKey, nextHitPage, startPage, stepMatch, type BookFind, type Hit, type HitPage } from "./find";
import { BookFindBar, FindBar, PageHits, type FindStatus } from "./FindBar";
import { currentEntry, outlineTree, type OutlineNode } from "./outline";
import { useActiveRef } from "./active";

/** Width ÷ height assumed for a comic page until it has loaded. */
const DEFAULT_ASPECT = 2 / 3;
/** Space between the two pages of a spread. */
const GAP = 4;
/** A wheel turn of a page this soon after the last one is ignored (a trackpad sends many). */
const WHEEL_COOLDOWN = 350;

const NO_ANSWER = "The page didn’t arrive.";
const NOT_A_PICTURE = "The page arrived, but it isn’t a picture that can be shown.";

function useSize(ref: React.RefObject<HTMLElement | null>) {
  const [size, setSize] = useState({ w: 0, h: 0 });
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => setSize({ w: el.clientWidth, h: el.clientHeight });
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref]);
  return size;
}

/** CSS sizes of the pages of one view. */
function layoutView(pages: number[], aspect: (p: number) => number, fit: Fit, zoom: number, stage: { w: number; h: number }) {
  const gaps = GAP * (pages.length - 1);
  const ratios = pages.map(aspect);
  const sum = ratios.reduce((a, r) => a + r, 0) || 1;
  let h: number;
  if (fit === "width") {
    h = (stage.w * zoom - gaps) / sum;
  } else {
    h = stage.h * zoom;
    const width = h * sum + gaps;
    const room = stage.w * zoom;
    if (width > room) h = (room - gaps) / sum;
  }
  h = Math.max(40, h);
  return ratios.map((r) => ({ w: Math.round(h * r), h: Math.round(h) }));
}

export function PagedReader({
  book,
  hit,
  onProgress,
  onClose,
  onOpenElsewhere,
}: {
  book: ReaderBook;
  /** Opened from a search hit: start at its page and mark its words there. */
  hit?: Hit;
  onProgress: (p: ReaderPosition) => void;
  onClose: () => void;
  onOpenElsewhere: () => void;
}) {
  const kind = book.kind === "pdf" ? "pdf" : "comic";
  // In a comics library a PDF is almost always a comic: it reads like one (single
  // page, fit page, right-to-left option) and shares the comic layout choices.
  const libraryKind = useUI((s) => s.library?.kind);
  const look = kind === "pdf" && libraryKind !== "comics" ? "pdf" : "comic";
  const single = book.kind === "image" || book.pages <= 1;
  const [prefs, setPrefs] = useState(() => pagedPrefs(look));
  const layout: Layout = single ? "single" : prefs.layout;
  const fit = prefs.fit;
  const [zoom, setZoom] = useState(1);
  const [rtl, setRtl] = useState(book.rtl && look === "comic");
  // The matching page being shown: the hit's, then whichever of the book's matching pages the
  // reader moved to (its words found again there).
  const [active, setActive] = useState<HitPage | undefined>(() => (hit ? { at: hit.at, highlight: hit.highlight, snippet: hit.snippet } : undefined));
  // A search hit opens at its page (the reader's own position otherwise).
  const hitPage = active ? startPage(active.at, book.pages) : null;
  const [page, setPage] = useState(() => hitPage ?? pageFromPosition(book.position, book.pages));
  const terms = useMemo(() => active?.highlight ?? [], [active]);
  // Words to mark (or, failing that, a snippet to show): PDF pages are searched by the helper;
  // comics have no text, so their hits show the snippet.
  const searched = !!active && (terms.length > 0 || !!active.snippet);
  const willSearch = kind === "pdf" && hitPage != null && terms.length > 0;
  const [find, setFind] = useState<{ status: FindStatus; matches: PageMatch[]; current: number }>(() => ({
    status: willSearch ? "searching" : "done",
    matches: [],
    current: 0,
  }));
  const [findOpen, setFindOpen] = useState(() => !!hit && (searched || !!hit.newerVersion));
  const showMatches = findOpen && page === hitPage && find.matches.length > 0;
  // The reader's own find (Ctrl+F, PDFs): the words searched in the whole book by the PDF helper,
  // whether or not the book was indexed. `findFocus` is null while its field is closed.
  const [findText, setFindText] = useState("");
  const [findFocus, setFindFocus] = useState<number | null>(null);
  const [bookFind, setBookFind] = useState<BookFind | null>(null);
  const findRun = useRef(0);
  const findOpenRef = useRef(false);
  findOpenRef.current = findFocus != null;
  // The book's matching pages (they arrive after the book opened), by page index.
  const matchingPages = bookFind ? bookFind.pages : hit?.pages;
  const hitPages = useMemo(() => {
    const out = new Map<number, HitPage>();
    for (const p of matchingPages ?? []) {
      const n = startPage(p.at, book.pages);
      if (n != null && !out.has(n)) out.set(n, p);
    }
    return out;
  }, [matchingPages, book.pages]);
  const hitPageList = useMemo(() => [...hitPages.keys()].sort((a, b) => a - b), [hitPages]);
  // Moving back to the previous matching page starts at its last match.
  const fromEnd = useRef(false);
  const [aspects, setAspects] = useState<Record<number, number>>(() =>
    Object.fromEntries(book.sizes.map(([w, h], i) => [i, w > 0 && h > 0 ? w / h : DEFAULT_ASPECT])),
  );
  // Pages that couldn't be shown, and why (after the reader's own second try).
  const [failed, setFailed] = useState<Record<number, string>>({});
  // How often a page was asked for again (part of its URL), and the pages being asked for now.
  const [retries, setRetries] = useState<Record<number, number>>({});
  const [asking, setAsking] = useState<Record<number, boolean>>({});
  const secondTry = useRef(new Set<number>());
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [stripOpen, setStripOpen] = useState(false);
  // A PDF's bookmarks, from the PDF helper: the contents panel (no button when there are none).
  const [outline, setOutline] = useState<OutlineItem[]>([]);
  const [tocOpen, setTocOpen] = useState(false);
  useEffect(() => {
    if (book.kind !== "pdf") return;
    let gone = false;
    api
      .readerOutline(book.token)
      .then((items) => !gone && setOutline(items))
      .catch(() => undefined); // no contents panel then
    return () => {
      gone = true;
    };
  }, [book.kind, book.token]);
  const chrome = useChrome();
  // Tabs not shown keep their book open but take no keys.
  const activeRef = useActiveRef();
  const scrollRef = useRef<HTMLDivElement>(null);
  const stage = useSize(scrollRef);
  const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;

  const aspect = useCallback((p: number) => aspects[p] ?? DEFAULT_ASPECT, [aspects]);
  // A landscape scan is a double page already: it stands alone in a spread.
  const wide = useCallback((p: number) => (aspects[p] ?? 0) > 1.05, [aspects]);
  const list = useMemo(() => views(book.pages, layout, wide), [book.pages, layout, wide]);
  const at = viewOf(list, page);
  const view = list[at] ?? [0];

  const setPref = (p: Partial<typeof prefs>) => {
    const next = { ...prefs, ...p };
    setPrefs(next);
    savePagedPrefs(look, next);
  };

  const learn = useCallback((p: number, ratio: number) => {
    if (!Number.isFinite(ratio) || ratio <= 0) return;
    setAspects((a) => (Math.abs((a[p] ?? 0) - ratio) < 0.01 ? a : { ...a, [p]: ratio }));
  }, []);

  const url = useCallback(
    (p: number, cssWidth: number) => api.readerPageUrl(book, p, kind === "pdf" ? renderWidth(cssWidth, dpr) : undefined, retries[p]),
    [book, kind, dpr, retries],
  );

  // ---- Moving ------------------------------------------------------------------------------

  const scrollToPage = useCallback((p: number, behavior: ScrollBehavior = "auto") => {
    const el = scrollRef.current?.querySelector<HTMLElement>(`[data-page="${p}"]`);
    if (el && scrollRef.current) scrollRef.current.scrollTo({ top: el.offsetTop, behavior });
  }, []);

  const go = useCallback(
    (move: Move) => {
      if (layout === "vertical") {
        const el = scrollRef.current;
        if (!el) return;
        if (move === "first") return el.scrollTo({ top: 0 });
        if (move === "last") return el.scrollTo({ top: el.scrollHeight });
        el.scrollBy({ top: (move === "next" ? 1 : -1) * el.clientHeight * 0.9 });
        return;
      }
      const next = step(at, move, list.length);
      setPage(list[next]?.[0] ?? 0);
    },
    [layout, at, list],
  );

  const jump = useCallback(
    (p: number) => {
      const target = Math.max(0, Math.min(book.pages - 1, p));
      setPage(target);
      if (layout === "vertical") scrollToPage(target);
    },
    [book.pages, layout, scrollToPage],
  );

  // A new view starts at its top (and, zoomed in, at the side the reading starts from).
  useLayoutEffect(() => {
    if (layout === "vertical") return;
    const el = scrollRef.current;
    if (el) el.scrollTo({ top: 0, left: rtl ? el.scrollWidth : 0 });
  }, [at, layout, rtl]);

  // Turning back to a page that failed tries it afresh.
  useEffect(() => {
    if (layout === "vertical") return;
    secondTry.current.clear();
    setFailed((f) => (Object.keys(f).length ? {} : f));
  }, [at, layout]);

  // Where the strip starts: the page the reader left off at.
  const restored = useRef(false);
  useLayoutEffect(() => {
    if (layout !== "vertical") {
      restored.current = false;
      return;
    }
    if (!restored.current && stage.h > 0) {
      restored.current = true;
      scrollToPage(page);
    }
  }, [layout, stage.h, page, scrollToPage]);

  // In the strip, the page at the top third of the window is the current one.
  const [stripEnd, setStripEnd] = useState(false);
  useEffect(() => {
    if (layout !== "vertical") return;
    const el = scrollRef.current;
    if (!el) return;
    let frame = 0;
    const onScroll = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        const line = el.scrollTop + el.clientHeight * 0.33;
        const boxes = el.querySelectorAll<HTMLElement>("[data-page]");
        let current = 0;
        for (const box of boxes) {
          if (box.offsetTop <= line) current = Number(box.dataset.page);
          else break;
        }
        setPage(current);
        setStripEnd(el.scrollTop + el.clientHeight >= el.scrollHeight - 4);
      });
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      el.removeEventListener("scroll", onScroll);
      cancelAnimationFrame(frame);
    };
  }, [layout]);

  // Tell the library where we are.
  useEffect(() => {
    if (layout === "vertical") {
      const finished = stripEnd || page >= book.pages - 1;
      onProgress({ position: String(page), page, pages: book.pages, fraction: finished ? 1 : (page + 1) / book.pages, finished });
      return;
    }
    const p = progressAt(list, at, book.pages);
    onProgress({ position: String(p.page), page: p.page, pages: book.pages, fraction: p.fraction, finished: p.finished });
  }, [layout, list, at, page, stripEnd, book.pages, onProgress]);

  // ---- A search hit: its words found again on its page ---------------------------------------

  useEffect(() => {
    if (!willSearch || hitPage == null) return;
    let gone = false;
    api
      .readerFind(book.token, hitPage, terms)
      .then((r) => {
        if (gone) return;
        const current = fromEnd.current ? Math.max(0, r.matches.length - 1) : 0;
        fromEnd.current = false;
        setFind({ status: "done", matches: r.matches, current });
      })
      .catch(() => !gone && setFind({ status: "failed", matches: [], current: 0 }));
    return () => {
      gone = true;
    };
  }, [book.token, terms, hitPage, willSearch]);

  const stepFind = useCallback((dir: 1 | -1) => setFind((f) => ({ ...f, current: stepMatch(f.current, f.matches.length, dir) })), []);

  /** Go to the book's next (or previous) matching page from the page on screen; false at the end. */
  const stepHitPage = useCallback(
    (dir: 1 | -1, atEnd = false) => {
      // The reader's own find goes round the book: after the last match, the first.
      const round = bookFind && hitPageList.length ? (dir > 0 ? hitPageList[0] : hitPageList[hitPageList.length - 1]) : null;
      const target = nextHitPage(hitPageList, page, dir) ?? (round !== page ? round : null);
      const next = target == null ? undefined : hitPages.get(target);
      if (target == null || !next) return false;
      fromEnd.current = atEnd;
      setActive(next);
      setFind({ status: kind === "pdf" && next.highlight.length > 0 ? "searching" : "done", matches: [], current: 0 });
      setFindOpen(true);
      jump(target);
      return true;
    },
    [hitPageList, hitPages, page, kind, jump, bookFind],
  );

  /** Show matching page `p` and mark its words there. */
  const showFound = useCallback(
    (p: HitPage) => {
      const n = startPage(p.at, book.pages);
      if (n == null) return;
      setActive(p);
      setFind({ status: p.highlight.length > 0 ? "searching" : "done", matches: [], current: 0 });
      setFindOpen(true);
      jump(n);
    },
    [book.pages, jump],
  );

  /**
   * Search the whole book for `text` (Enter in the find field): from the page on screen to the end,
   * then round from the start. The first match found is shown at once; the count grows as the
   * search goes on.
   */
  const findInBook = useCallback(
    (text: string) => {
      const run = ++findRun.current;
      const terms = cleanTerms([text]);
      if (!terms.length) {
        setBookFind(null);
        return;
      }
      const from = page;
      const total = book.pages;
      let found: HitPage[] = [];
      let done = 0;
      let shown = false;
      setBookFind({ terms, pages: [], done: 0, total, searching: true, failed: false });
      // The pages from here to the end, then from the start up to here.
      const more = (start: number, until: number, round: boolean): Promise<void> =>
        api.readerFindPages(book.token, terms, start, until).then((r) => {
          if (findRun.current !== run) return;
          const searchedTo = r.next ?? until;
          done += searchedTo - start;
          found = addPlaces(found, r.found.map((f) => ({ at: { page: f.page }, highlight: terms, matches: f.matches })));
          const next = r.next != null ? ([r.next, until, round] as const) : !round && from > 0 ? ([0, from, true] as const) : null;
          setBookFind({ terms, pages: found, done, total, searching: next != null, failed: false });
          if (!shown && r.found.length) {
            shown = true;
            showFound(found.find((p) => "page" in p.at && p.at.page === r.found[0].page)!);
          }
          if (next) return more(...next);
        });
      more(from, total, false).catch(() => findRun.current === run && setBookFind({ terms, pages: found, done, total, searching: false, failed: true }));
    },
    [book.token, book.pages, page, showFound],
  );

  /** Enter in the find field: search for new words, or go on to the next (Shift: previous) match. */
  const submitFind = (dir: 1 | -1) => {
    const terms = cleanTerms([findText]);
    if (bookFind && terms.join(" ").toLowerCase() === bookFind.terms.join(" ").toLowerCase()) stepThrough(dir);
    else findInBook(findText);
  };

  const closeBookFind = useCallback(() => {
    findRun.current++;
    setFindFocus(null);
    setBookFind(null);
    setFindOpen(false);
    setActive(undefined);
  }, []);
  const openBookFind = useCallback(() => {
    if (kind !== "pdf") return;
    setFindFocus((n) => (n ?? 0) + 1);
    setFindOpen(true);
  }, [kind]);

  /** Up / Down through the matches of the page, then on to the next matching page. */
  const stepThrough = useCallback(
    (dir: 1 | -1) => {
      const { current, matches } = find;
      const inside = showMatches && (dir > 0 ? current < matches.length - 1 : current > 0);
      if (inside || (!stepHitPage(dir, dir < 0) && showMatches)) stepFind(dir);
    },
    [find, showMatches, stepHitPage, stepFind],
  );

  // The current match is kept in view (zoomed in, or in the strip).
  const currentMatch = find.current;
  useEffect(() => {
    if (!showMatches) return;
    const frame = requestAnimationFrame(() => scrollRef.current?.querySelector(".reader__hit.is-current")?.scrollIntoView?.({ block: "nearest", inline: "nearest" }));
    return () => cancelAnimationFrame(frame);
  }, [showMatches, currentMatch, zoom]);

  // ---- Keys, wheel, clicks and dragging ------------------------------------------------------

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!activeRef.current) return;
      // Esc closes the find first (then the reader).
      if (e.key === "Escape" && findOpenRef.current && !e.defaultPrevented) {
        e.preventDefault();
        closeBookFind();
        return;
      }
      // Ctrl/⌘+F: find in this book (also from View › Find).
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "f" && !e.defaultPrevented) {
        e.preventDefault();
        openBookFind();
        return;
      }
      if (e.altKey || e.metaKey || keyForControl(e)) return;
      // On the hit's page, Up / Down (and Enter) move between its matches, and on to the book's
      // other matching pages; Left / Right turn pages.
      const dir = showMatches || (findOpen && hitPageList.length > 1) ? matchKey(e) : null;
      if (dir) {
        e.preventDefault();
        stepThrough(dir);
        return;
      }
      if (e.ctrlKey) {
        if (e.key === "=" || e.key === "+") setZoom((z) => zoomStep(z, 1));
        else if (e.key === "-") setZoom((z) => zoomStep(z, -1));
        else if (e.key === "0") setZoom(1);
        else return;
        e.preventDefault();
        return;
      }
      if (e.key === "+" || e.key === "=") return void (e.preventDefault(), setZoom((z) => zoomStep(z, 1)));
      if (e.key === "-") return void (e.preventDefault(), setZoom((z) => zoomStep(z, -1)));
      if (e.key === "0") return void (e.preventDefault(), setZoom(1));
      if (layout === "vertical" && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
        e.preventDefault();
        scrollRef.current?.scrollBy({ top: e.key === "ArrowDown" ? 120 : -120 });
        return;
      }
      const move = keyMove(e.key, { rtl, layout, shift: e.shiftKey });
      if (!move) return;
      e.preventDefault();
      go(move);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [rtl, layout, go, showMatches, findOpen, hitPageList.length, stepThrough, activeRef, openBookFind, closeBookFind]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    let last = 0;
    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey) {
        e.preventDefault();
        setZoom((z) => zoomStep(z, e.deltaY < 0 ? 1 : -1));
        return;
      }
      if (layout === "vertical" || Math.abs(e.deltaY) < Math.abs(e.deltaX)) return;
      // Turn the page once the page itself can't scroll further that way.
      const atTop = el.scrollTop <= 0;
      const atBottom = el.scrollTop + el.clientHeight >= el.scrollHeight - 1;
      const down = e.deltaY > 0;
      if ((down && !atBottom) || (!down && !atTop)) return;
      e.preventDefault();
      const now = performance.now();
      if (now - last < WHEEL_COOLDOWN) return;
      last = now;
      go(down ? "next" : "prev");
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [layout, go]);

  const drag = useRef<{ x: number; y: number; left: number; top: number; moved: boolean } | null>(null);
  const onPointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    const el = scrollRef.current!;
    drag.current = { x: e.clientX, y: e.clientY, left: el.scrollLeft, top: el.scrollTop, moved: false };
  };
  const onPointerMove = (e: React.PointerEvent) => {
    chrome.show();
    const d = drag.current;
    const el = scrollRef.current;
    if (!d || !el || !(e.buttons & 1)) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (!d.moved && Math.hypot(dx, dy) < 5) return;
    const pannable = el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1;
    if (!pannable) return;
    d.moved = true;
    el.scrollLeft = d.left - dx;
    el.scrollTop = d.top - dy;
  };
  const onPointerUp = (e: React.PointerEvent) => {
    const d = drag.current;
    drag.current = null;
    if (!d || d.moved || e.button !== 0) return;
    if ((e.target as Element).closest("button, a, input")) return;
    const rect = scrollRef.current!.getBoundingClientRect();
    const zone = clickZone(e.clientX - rect.left, rect.width, rtl);
    if (zone === "controls") chrome.toggle();
    else go(zone);
  };

  // ---- Prefetch: the next views (and the one before) start loading now ----------------------

  const sizes = layoutView(view, aspect, fit, zoom, stage);
  useEffect(() => {
    if (layout === "vertical" || !stage.w) return;
    const near = [list[at + 1], list[at + 2], list[at - 1]].filter(Boolean) as number[][];
    const width = sizes[0]?.w ?? stage.w;
    for (const p of near.flat()) {
      const img = new Image();
      img.decoding = "async";
      img.src = url(p, width);
    }
    // `sizes` is new every render; the first page's width is what matters.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [at, list, layout, url, stage.w, sizes[0]?.w]);

  // ---- Rendering -------------------------------------------------------------------------

  const where = layout === "vertical" || view.length === 1 ? `${page + 1} / ${book.pages}` : `${view[0] + 1}–${view[view.length - 1] + 1} / ${book.pages}`;
  const pageLabel = (p: number) => `Page ${p + 1} of ${book.pages}`;
  /** Ask for page `p` again: shown when it arrives now, else the reason it gives. */
  const askAgain = async (p: number, cssWidth: number) => {
    const n = (retries[p] ?? 0) + 1;
    setAsking((a) => ({ ...a, [p]: true }));
    const why = await fetchPage(api.readerPageUrl(book, p, kind === "pdf" ? renderWidth(cssWidth, dpr) : undefined, n));
    if (!mounted.current) return;
    setRetries((r) => ({ ...r, [p]: n }));
    setAsking((a) => ({ ...a, [p]: false }));
    setFailed(({ [p]: _, ...rest }) => (why == null ? rest : { ...rest, [p]: why }));
  };
  // An `<img>` doesn't say why it failed. One failure may be a passing one, so the page is asked
  // for once more, which also tells the reason if it fails again.
  const fail = (p: number, cssWidth: number) => {
    if (asking[p]) return;
    if (secondTry.current.has(p)) return setFailed((f) => ({ ...f, [p]: NOT_A_PICTURE }));
    secondTry.current.add(p);
    void askAgain(p, cssWidth);
  };
  const shown = (p: number, ratio: number) => {
    secondTry.current.delete(p);
    learn(p, ratio);
  };

  const pageEl = (p: number, w: number, h: number, lazy: boolean) =>
    failed[p] != null ? (
      <div key={p} className="reader__page reader__page--failed" style={{ width: w, height: layout === "vertical" ? h : undefined, minHeight: Math.min(h, 360) }} data-page={layout === "vertical" ? p : undefined}>
        <p>This page couldn’t be shown.</p>
        <p className="reader__page-why">{failed[p]}</p>
        <div className="reader__page-actions">
          <Button size="sm" icon={<RotateCw size={14} />} disabled={asking[p]} onClick={() => void askAgain(p, w)}>
            {asking[p] ? "Trying…" : "Try again"}
          </Button>
          {kind === "pdf" && <OpenElsewhere kind="pdf" onClick={onOpenElsewhere} />}
        </div>
      </div>
    ) : showMatches && p === hitPage ? (
      // The hit's page carries its matches, positioned as fractions of the page.
      <div key={p} className="reader__page-wrap" style={{ width: w, height: h }} data-page={layout === "vertical" ? p : undefined}>
        <PageImage key={retries[p] ?? 0} src={url(p, w)} w={w} h={h} label={pageLabel(p)} lazy={lazy} onRatio={(r) => shown(p, r)} onFail={() => fail(p, w)} />
        <PageHits matches={find.matches} current={find.current} />
      </div>
    ) : (
      <PageImage key={`${p}-${retries[p] ?? 0}`} src={url(p, w)} w={w} h={h} label={pageLabel(p)} lazy={lazy} page={layout === "vertical" ? p : undefined} onRatio={(r) => shown(p, r)} onFail={() => fail(p, w)} />
    );

  let content;
  if (layout === "vertical") {
    const stripW = (p: number) => {
      const r = aspect(p);
      if (fit === "width") return Math.round(stage.w * zoom);
      return Math.round(Math.min(stage.w * zoom, stage.h * zoom * r));
    };
    content = (
      <div className="reader__strip">
        {Array.from({ length: book.pages }, (_, p) => {
          const w = stripW(p);
          return pageEl(p, w, Math.round(w / aspect(p)), Math.abs(p - page) > 2);
        })}
      </div>
    );
  } else {
    const order = displayOrder(view, rtl);
    content = (
      <div className="reader__spread" style={{ gap: GAP } as CSSProperties}>
        {order.map((p) => {
          const s = sizes[view.indexOf(p)] ?? { w: 0, h: 0 };
          return pageEl(p, s.w, s.h, false);
        })}
      </div>
    );
  }

  const leftMove: Move = rtl ? "next" : "prev";
  const rightMove: Move = rtl ? "prev" : "next";
  const moveLabel = (m: Move) => (m === "next" ? "Next page" : "Previous page");

  return (
    <div className={["reader__paged", `reader__paged--${layout}`, chrome.visible ? "" : "is-calm"].join(" ")} onMouseMove={chrome.show}>
      <TopBar
        chrome={chrome}
        title={book.title}
        where={where}
        onClose={onClose}
        optionsOpen={optionsOpen}
        onOptions={() => {
          setOptionsOpen((o) => !o);
          chrome.pin("options", !optionsOpen);
        }}
        extra={
          outline.length > 0 ? (
            <IconButton
              label={tocOpen ? "Hide contents" : "Contents"}
              icon={<List size={17} />}
              active={tocOpen}
              aria-expanded={tocOpen}
              onClick={() => {
                setTocOpen((o) => !o);
                chrome.pin("toc", !tocOpen);
              }}
            />
          ) : undefined
        }
      />
      {tocOpen && outline.length > 0 && (
        <nav className="reader__toc" aria-label="Contents">
          <h2>Contents</h2>
          <OutlineList
            nodes={outlineTree(outline)}
            current={currentEntry(outline, page)}
            onPick={(p) => {
              jump(p);
              setTocOpen(false);
              chrome.pin("toc", false);
            }}
          />
        </nav>
      )}
      <OptionsPanel
        open={optionsOpen}
        label="View options"
        onClose={() => {
          setOptionsOpen(false);
          chrome.pin("options", false);
        }}
      >
        {!single && (
          <OptionRow label="Pages">
            <Segmented
              label="Pages"
              size="sm"
              value={prefs.layout}
              onChange={(v) => setPref({ layout: v })}
              options={[
                { value: "single", label: "One page" },
                { value: "spread", label: "Two pages" },
                { value: "vertical", label: "Scroll down" },
              ]}
            />
          </OptionRow>
        )}
        <OptionRow label="Size">
          <Segmented
            label="Size"
            size="sm"
            value={fit}
            onChange={(v) => setPref({ fit: v })}
            options={[
              { value: "page", label: "Fit page" },
              { value: "width", label: "Fit width" },
            ]}
          />
        </OptionRow>
        <OptionRow label="Zoom">
          <div className="reader__zoom">
            <IconButton size="sm" label="Zoom out" shortcut="−" icon={<Minus size={14} />} disabled={zoom <= 1} onClick={() => setZoom((z) => zoomStep(z, -1))} />
            <button type="button" className="reader__zoom-value" onClick={() => setZoom(1)} title="Back to 100%">
              {Math.round(zoom * 100)}%
            </button>
            <IconButton size="sm" label="Zoom in" shortcut="+" icon={<Plus size={14} />} disabled={zoom >= 4} onClick={() => setZoom((z) => zoomStep(z, 1))} />
          </div>
        </OptionRow>
        {look === "comic" && !single && (
          <OptionRow label="Reading direction">
            <Segmented
              label="Reading direction"
              size="sm"
              value={rtl ? "rtl" : "ltr"}
              onChange={(v) => {
                const next = v === "rtl";
                setRtl(next);
                api.readerSetRtl(book.token, next).catch(() => undefined);
              }}
              options={[
                { value: "ltr", label: "Left to right" },
                { value: "rtl", label: "Right to left (manga)" },
              ]}
            />
          </OptionRow>
        )}
      </OptionsPanel>

      <div
        ref={scrollRef}
        className={["reader__stage", zoom > 1 && "is-zoomed"].filter(Boolean).join(" ")}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        aria-label={where}
      >
        {stage.w > 0 && content}
      </div>

      {findFocus != null ? (
        <BookFindBar
          value={findText}
          onChange={setFindText}
          onSubmit={submitFind}
          focus={findFocus}
          count={bookMatchText(bookMatch(bookFind?.pages ?? [], page === hitPage && find.status === "done" ? page : null, find.current))}
          message={bookFindMessage(bookFind, "page")}
          onStep={bookFind?.pages.length ? stepThrough : null}
          onClose={closeBookFind}
        />
      ) : findOpen && hit && (hit.newerVersion || page === hitPage || hitPageList.length > 1) && (
        <FindBar
          status={find.status}
          count={page === hitPage ? find.matches.length : 0}
          current={find.current}
          snippet={active?.snippet}
          newerVersion={hit.newerVersion}
          searched={searched && page === hitPage}
          onStep={stepFind}
          onClose={() => setFindOpen(false)}
          pages={{
            index: hitPageList.indexOf(page),
            count: hitPageList.length,
            hasPrev: nextHitPage(hitPageList, page, -1) != null,
            hasNext: nextHitPage(hitPageList, page, 1) != null,
            onStep: (dir) => void stepHitPage(dir),
          }}
        />
      )}

      {!single && (
        <BottomBar chrome={chrome}>
          {stripOpen && <PageStrip book={book} page={page} rtl={rtl} url={url} onPick={jump} />}
          <div className="reader__nav">
            <IconButton label={moveLabel(leftMove)} icon={<ChevronLeft size={18} />} onClick={() => go(leftMove)} />
            <input
              type="range"
              className="reader__scrubber"
              min={1}
              max={book.pages}
              value={page + 1}
              dir={rtl ? "rtl" : "ltr"}
              aria-label="Page"
              aria-valuetext={pageLabel(page)}
              onChange={(e) => jump(Number(e.target.value) - 1)}
            />
            <IconButton label={moveLabel(rightMove)} icon={<ChevronRight size={18} />} onClick={() => go(rightMove)} />
            <IconButton label={stripOpen ? "Hide pages" : "Show pages"} icon={<GalleryHorizontal size={17} />} active={stripOpen} onClick={() => setStripOpen((o) => !o)} />
          </div>
        </BottomBar>
      )}
    </div>
  );
}

/** Fetch a page that an `<img>` couldn't show: null when it arrives, else the reason in words. */
async function fetchPage(src: string): Promise<string | null> {
  try {
    const answer = await fetch(src);
    if (!answer.ok) return (await answer.text()) || NO_ANSWER;
    await answer.arrayBuffer();
    return null;
  } catch {
    return NO_ANSWER;
  }
}

function PageImage({
  src,
  w,
  h,
  label,
  lazy,
  page,
  onRatio,
  onFail,
}: {
  src: string;
  w: number;
  h: number;
  label: string;
  lazy: boolean;
  page?: number;
  onRatio: (r: number) => void;
  onFail: () => void;
}) {
  const [loaded, setLoaded] = useState(false);
  return (
    <img
      className={["reader__page", loaded && "is-loaded"].filter(Boolean).join(" ")}
      src={src}
      alt={label}
      width={w}
      height={h}
      style={{ width: w, height: h }}
      loading={lazy ? "lazy" : "eager"}
      decoding="async"
      draggable={false}
      data-page={page}
      onLoad={(e) => {
        const img = e.currentTarget;
        if (img.naturalWidth && img.naturalHeight) onRatio(img.naturalWidth / img.naturalHeight);
        setLoaded(true);
      }}
      onError={onFail}
    />
  );
}

/** Small pictures of every page, to jump to one. */
function PageStrip({ book, page, rtl, url, onPick }: { book: ReaderBook; page: number; rtl: boolean; url: (p: number, w: number) => string; onPick: (p: number) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    ref.current?.querySelector<HTMLElement>(`[data-thumb="${page}"]`)?.scrollIntoView({ block: "nearest", inline: "center" });
  }, [page]);
  return (
    <div ref={ref} className="reader__thumbs" dir={rtl ? "rtl" : "ltr"} role="list" aria-label="Pages">
      {Array.from({ length: book.pages }, (_, p) => (
        <button
          key={p}
          type="button"
          role="listitem"
          data-thumb={p}
          className={["reader__thumb", p === page && "is-current"].filter(Boolean).join(" ")}
          aria-current={p === page ? "page" : undefined}
          aria-label={`Go to page ${p + 1}`}
          onClick={() => onPick(p)}
        >
          <img src={url(p, 96)} alt="" loading="lazy" decoding="async" draggable={false} />
          <span>{p + 1}</span>
        </button>
      ))}
    </div>
  );
}

/** A PDF's bookmarks, nested; one pointing nowhere in this file is shown but can't be picked. */
function OutlineList({ nodes, current, onPick }: { nodes: OutlineNode[]; current: number | null; onPick: (page: number) => void }) {
  return (
    <ol>
      {nodes.map((node) => {
        const here = node.index === current;
        return (
          <li key={node.index}>
            <button
              type="button"
              className={["reader__toc-item", here && "is-current"].filter(Boolean).join(" ")}
              aria-current={here ? "location" : undefined}
              disabled={node.page == null}
              onClick={() => node.page != null && onPick(node.page)}
            >
              {node.title}
            </button>
            {node.children.length > 0 && <OutlineList nodes={node.children} current={current} onPick={onPick} />}
          </li>
        );
      })}
    </ol>
  );
}
