import { BookOpen, CloudOff, ExternalLink, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { api, type Item, type ReaderBook, type ReaderPosition } from "../../api";
import { applyReading, useReader, type ReaderTarget } from "../../state/reader";
import { Button, IconButton, Spinner, toast } from "../../ui";
import { EpubReader } from "./EpubReader";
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

export function Reader() {
  const target = useReader((s) => s.target);
  if (!target) return null;
  return <ReaderOverlay key={target.uid} target={target} />;
}

type Load = { state: "loading" } | { state: "ready"; book: ReaderBook } | { state: "error"; message: string; path?: string };

const OFFLINE = "Download it in Details to read it.";
/** Errors that send the reader to the PDF app ("too large to show here", no page renderer). */
const USE_PDF_APP = /Open it in your PDF app/;

/** The PDF the reader would have opened: preferred, else a main one, else any that is here. */
function pdfToOpen(item: Pick<Item, "files">): string | undefined {
  const pdfs = item.files.filter((f) => f.state !== "missing" && (f.format === "PDF" || f.mediaType === "application/pdf"));
  return (pdfs.find((f) => f.preferred) ?? pdfs.find((f) => f.role === "main") ?? pdfs[0])?.path;
}

function ReaderOverlay({ target }: { target: ReaderTarget }) {
  const close = useReader((s) => s.close);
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
    if (!book || !pos) return Promise.resolve();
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
    api
      .readerOpen(target.uid)
      .then((book) => {
        if (gone) {
          api.readerClose(book.token).catch(() => undefined);
          return;
        }
        bookRef.current = book;
        applyReading(book.uid, { reading: book.reading });
        setLoad({ state: "ready", book });
      })
      .catch(async (e) => {
        const message = String(e).replace(/^Error: /, "");
        // "Open it in your PDF app": offer the button that does it.
        const path = USE_PDF_APP.test(message) ? await api.itemGet(target.uid).then(pdfToOpen, () => undefined) : undefined;
        if (!gone) setLoad({ state: "error", message, path });
      });
    return () => {
      gone = true;
      const book = bookRef.current;
      send().finally(() => {
        if (book) api.readerClose(book.token).catch(() => undefined);
      });
    };
  }, [target.uid, target.onlineOnly, send]);

  // Focus moves into the reader and back to where it was (the grid, with its selection) after.
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    rootRef.current?.focus();
    return () => before?.focus?.({ preventScroll: true });
  }, []);

  // Esc closes from anywhere in the reader (menus and panels catch their own Esc first).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented) {
        e.preventDefault();
        close();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [close]);

  const openElsewhere = (path?: string) => {
    if (!path) return;
    api.openPath(path).catch((e) => toast({ tone: "error", title: "Couldn't open the file", description: String(e) }));
  };

  let body: ReactNode;
  if (load.state === "loading") {
    body = (
      <ReaderMessage icon={<Spinner size={20} />} title={`Opening ${target.title}…`} onClose={close} />
    );
  } else if (load.state === "error") {
    const offline = load.message === OFFLINE;
    body = (
      <ReaderMessage
        icon={offline ? <CloudOff size={26} /> : <BookOpen size={26} />}
        title={offline ? "This item is online only" : "This can’t be shown here"}
        onClose={close}
        action={load.path ? <OpenElsewhere kind="pdf" onClick={() => openElsewhere(load.path)} /> : undefined}
      >
        {load.message}
      </ReaderMessage>
    );
  } else if (load.book.kind === "epub") {
    body = <EpubReader book={load.book} onProgress={report} onClose={close} />;
  } else {
    body = <PagedReader book={load.book} onProgress={report} onClose={close} onOpenElsewhere={() => openElsewhere(load.book.path)} />;
  }

  return (
    <div ref={rootRef} className="reader" role="dialog" aria-modal="true" aria-label={`Reading ${target.title}`} tabIndex={-1} onKeyDown={trapFocus}>
      {body}
    </div>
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
