import { BookOpen, CloudDownload, CloudOff, ExternalLink, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { api, type Item, type ReaderBook, type ReaderPosition } from "../../api";
import { askCloud } from "../../state/cloud";
import { applyReading, titleTab, useReader, type ReaderTarget } from "../../state/reader";
import { ReaderActive } from "./active";
import { Button, IconButton, Spinner, toast } from "../../ui";
import { EpubReader } from "./EpubReader";
import { hitPagesFrom, type Hit } from "./find";
import { hitWords } from "../library/inside";
import { PagedReader } from "./PagedReader";
import "./reader.css";

/** The reader, over the whole window. The library underneath stays exactly as it was. */
const FOCUSABLE = 'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** The reader is modal: Tab and Shift+Tab go round its own controls, never into the library behind it (F15). */
export function trapFocus(e: { key: string; shiftKey: boolean; currentTarget: HTMLElement; preventDefault: () => void }) {
  if (e.key !== "Tab") return;
  const root = e.currentTarget;
  const items = Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE));
  const active = document.activeElement;
  if (!items.length) {
    e.preventDefault();
    root.focus();
    return;
  }
  const first = items[0];
  const last = items[items.length - 1];
  if (e.shiftKey && (active === first || active === root || !root.contains(active))) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && (active === last || !root.contains(active))) {
    e.preventDefault();
    first.focus();
  }
}

/**
 * Every open document (a tab each, see ReaderTabs) stays mounted with its book open; only the
 * active one shows and takes the keyboard.
 */
export function Reader() {
  const tabs = useReader((s) => s.tabs);
  const active = useReader((s) => s.active);
  if (!tabs.length) return null;
  return (
    <>
      {/* A tab restored with its library opens its book when it is first shown. */}
      {tabs.filter((t) => t.loaded).map((t) => (
        <ReaderOverlay key={t.key} target={t} active={t.key === active} />
      ))}
    </>
  );
}

type Load =
  | { state: "loading" }
  | { state: "ready"; book: ReaderBook; hit?: Hit }
  | { state: "error"; message: string; path?: string; download?: { uid: string; title: string } };

const OFFLINE = "Download it in Details to read it.";
/** A search hit in an online-only file: the download is offered right here (with the usual confirmation). */
const OFFLINE_HIT = "Download it to read this page. Nothing is downloaded until you confirm.";
/** Errors that send the reader to the PDF app ("too large to show here", no page renderer). */
const USE_PDF_APP = /Open it in your PDF app/;

/** The PDF the reader would have opened: preferred, else a main one, else any that is here. */
function pdfToOpen(item: Pick<Item, "files">): string | undefined {
  const pdfs = item.files.filter((f) => f.state !== "missing" && (f.format === "PDF" || f.mediaType === "application/pdf"));
  return (pdfs.find((f) => f.preferred) ?? pdfs.find((f) => f.role === "main") ?? pdfs[0])?.path;
}

function ReaderOverlay({ target, active }: { target: ReaderTarget; active: boolean }) {
  const closeTab = useReader((s) => s.close);
  const close = useCallback(() => closeTab(target.key), [closeTab, target.key]);
  const activeRef = useRef(active);
  activeRef.current = active;
  const [load, setLoad] = useState<Load>(target.onlineOnly ? { state: "error", message: OFFLINE } : { state: "loading" });
  const rootRef = useRef<HTMLDivElement>(null);
  const bookRef = useRef<ReaderBook | null>(null);
  // Progress goes out at most every so often; the last one when the reader closes.
  const pending = useRef<ReaderPosition | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const send = useCallback(() => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = null;
    const book = bookRef.current;
    const pos = pending.current;
    pending.current = null;
    // Opened from a search hit: looking something up is not reading, nothing is saved (§6.4).
    if (!book || !pos || book.lookup) return Promise.resolve();
    return api
      .readerProgress(book.token, pos)
      .then(({ reading }) => applyReading(book.uid, { reading, progress: pos.finished ? 1 : pos.fraction }))
      .catch(() => undefined); // remembered next time; never worth interrupting reading for
  }, []);

  const report = useCallback(
    (pos: ReaderPosition) => {
      pending.current = pos;
      if (!timer.current) timer.current = setTimeout(send, 700);
    },
    [send],
  );

  // Open the book; close it (and say where we were) when the reader goes away.
  useEffect(() => {
    if (target.onlineOnly) return;
    let gone = false;
    const content = target.content;
    const opening: Promise<{ book: ReaderBook; hit?: Hit } | { download: { uid: string; title: string } }> = content
      ? api.readerOpenContent(content.hash, content.at).then((r) =>
          r.state === "open"
            ? { book: r.book, hit: { at: r.at, highlight: content.highlight ?? [], snippet: content.snippet, newerVersion: r.newerVersion } }
            : { download: { uid: r.uid, title: r.title } },
        )
      : api.readerOpen(target.uid).then((book) => ({ book }));
    opening
      .then((opened) => {
        if ("download" in opened) {
          if (!gone) setLoad({ state: "error", message: OFFLINE_HIT, download: opened.download });
          return;
        }
        const { book, hit } = opened;
        if (gone) {
          api.readerClose(book.token).catch(() => undefined);
          return;
        }
        bookRef.current = book;
        titleTab(target.key, book.title);
        if (!book.lookup) applyReading(book.uid, { reading: book.reading });
        setLoad({ state: "ready", book, hit });
        // From "Inside books": the file's other matching pages, to move between them.
        const search = content?.search;
        if (search && hit && !hit.newerVersion && content)
          api
            .searchInside({ text: search.text, itemUid: search.uid, books: 1, pagesPerBook: 500 })
            .then((r) => {
              const pages = hitPagesFrom(r, content.hash, hitWords);
              if (!gone && pages.length > 1) setLoad((l) => (l.state === "ready" && l.hit ? { ...l, hit: { ...l.hit, pages } } : l));
            })
            .catch(() => undefined); // the hit's own page is enough
      })
      .catch(async (e) => {
        const message = String(e).replace(/^Error: /, "");
        // "Open it in your PDF app": offer the button that does it.
        const path = USE_PDF_APP.test(message) && target.uid ? await api.itemGet(target.uid).then(pdfToOpen, () => undefined) : undefined;
        if (!gone) setLoad({ state: "error", message, path });
      });
    return () => {
      gone = true;
      const book = bookRef.current;
      send().finally(() => {
        if (book) api.readerClose(book.token).catch(() => undefined);
      });
    };
  }, [target, send]);

  // Focus moves into the reader when its tab shows, and back to where it was (the grid, with its
  // selection) when it goes.
  useEffect(() => {
    if (!active) return;
    const before = document.activeElement as HTMLElement | null;
    rootRef.current?.focus();
    return () => {
      if (!useReader.getState().active) before?.focus?.({ preventScroll: true });
    };
  }, [active]);

  // Esc goes back to the library from anywhere in the reader, leaving the document open in its tab
  // (menus and panels catch their own Esc first).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (activeRef.current && e.key === "Escape" && !e.defaultPrevented) {
        e.preventDefault();
        useReader.getState().show(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const openElsewhere = (path?: string) => {
    if (!path) return;
    api.openPath(path).catch((e) => toast({ tone: "error", title: "Couldn't open the file", description: String(e) }));
  };

  let body: ReactNode;
  if (load.state === "loading") {
    body = (
      <ReaderMessage icon={<Spinner size={20} />} title={target.title ? `Opening ${target.title}…` : "Opening the book…"} onClose={close} />
    );
  } else if (load.state === "error") {
    const offline = load.message === OFFLINE || !!load.download;
    const download = load.download;
    let action: ReactNode;
    if (load.path) action = <OpenElsewhere kind="pdf" onClick={() => openElsewhere(load.path)} />;
    else if (download)
      action = (
        <Button
          size="sm"
          variant="primary"
          icon={<CloudDownload size={14} />}
          onClick={() => {
            // The usual confirmation (size, where) asks before anything is downloaded.
            close();
            askCloud("download", { kind: "items", uids: [download.uid] }, download.title);
          }}
        >
          Download…
        </Button>
      );
    body = (
      <ReaderMessage
        icon={offline ? <CloudOff size={26} /> : <BookOpen size={26} />}
        title={download ? `${download.title} is online only` : offline ? "This item is online only" : "This can’t be shown here"}
        onClose={close}
        action={action}
      >
        {load.message}
      </ReaderMessage>
    );
  } else if (load.book.kind === "epub") {
    body = <EpubReader book={load.book} hit={load.hit} onProgress={report} onClose={close} />;
  } else {
    body = <PagedReader book={load.book} hit={load.hit} onProgress={report} onClose={close} onOpenElsewhere={() => openElsewhere(load.book.path)} />;
  }

  return (
    <ReaderActive.Provider value={active}>
      <div
        ref={rootRef}
        className="reader"
        role="dialog"
        aria-modal={active}
        aria-label={`Reading ${target.title}`}
        tabIndex={-1}
        onKeyDown={trapFocus}
        hidden={!active}
      >
        {body}
      </div>
    </ReaderActive.Provider>
  );
}

/** A calm full-window message (loading, or why the book can't be shown). */
export function ReaderMessage({
  icon,
  title,
  children,
  onClose,
  action,
}: {
  icon: ReactNode;
  title: string;
  children?: ReactNode;
  onClose: () => void;
  action?: ReactNode;
}) {
  return (
    <div className="reader__message">
      <IconButton className="reader__message-close" label="Close" shortcut="Esc" icon={<X size={18} />} onClick={onClose} />
      <div className="reader__message-box" role="status">
        <span className="reader__message-icon" aria-hidden>
          {icon}
        </span>
        <h2>{title}</h2>
        {children && <p>{children}</p>}
        <div className="reader__message-actions">
          {action}
          <Button onClick={onClose}>Back to the library</Button>
        </div>
      </div>
    </div>
  );
}

/** "Open in your PDF app" / "Open in another app". */
export function OpenElsewhere({ kind, onClick }: { kind: string; onClick: () => void }) {
  return (
    <Button size="sm" icon={<ExternalLink size={14} />} onClick={onClick}>
      {kind === "pdf" ? "Open in your PDF app" : "Open in another app"}
    </Button>
  );
}
