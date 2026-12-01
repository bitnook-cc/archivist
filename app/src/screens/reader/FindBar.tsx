import { ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Info, Search, X } from "lucide-react";
import { useEffect, useRef } from "react";
import type { PageMatch } from "../../api";
import { IconButton } from "../../ui";
import { findSummary, hitPagesSummary, NEWER_VERSION, rectStyle } from "./find";

export type FindStatus = "searching" | "done" | "failed";

/**
 * The small bar over a page opened from a search hit: "2 of 5" with the moves between the matches,
 * or — when the words can't be found on the page — the hit's snippet. Also says when a newer
 * version of the file was opened instead.
 */
export function FindBar({
  status,
  count,
  current,
  snippet,
  newerVersion,
  searched,
  onStep,
  onClose,
  pages,
}: {
  status: FindStatus;
  count: number;
  current: number;
  snippet?: string;
  newerVersion?: boolean;
  /** Whether words were looked for at all (else only the notes show). */
  searched: boolean;
  onStep: (dir: 1 | -1) => void;
  onClose: () => void;
  /** The book's other matching pages: where this one is among them, and the moves between them. */
  pages?: { index: number; count: number; hasPrev: boolean; hasNext: boolean; onStep: (dir: 1 | -1) => void; unit?: "page" | "chapter" };
}) {
  const none = searched && status !== "searching" && count === 0;
  return (
    <div className="reader__find" role="status" aria-live="polite">
      {newerVersion && (
        <p className="reader__find-note">
          <Info size={14} aria-hidden /> {NEWER_VERSION}
        </p>
      )}
      {searched && (
        <div className="reader__find-row">
          <Search size={14} aria-hidden />
          <span className="reader__find-count">{findSummary({ status, count, current })}</span>
          {count > 1 && (
            <>
              <IconButton size="sm" label="Previous match" shortcut="↑" icon={<ChevronUp size={15} />} onClick={() => onStep(-1)} />
              <IconButton size="sm" label="Next match" shortcut="↓" icon={<ChevronDown size={15} />} onClick={() => onStep(1)} />
            </>
          )}
        </div>
      )}
      {pages && pages.count > 1 && (
        <div className="reader__find-row">
          <span className="reader__find-count">{hitPagesSummary(pages.index, pages.count, pages.unit)}</span>
          <IconButton size="sm" label={`Previous ${pages.unit ?? "page"} with matches`} icon={<ChevronLeft size={15} />} disabled={!pages.hasPrev} onClick={() => pages.onStep(-1)} />
          <IconButton size="sm" label={`Next ${pages.unit ?? "page"} with matches`} icon={<ChevronRight size={15} />} disabled={!pages.hasNext} onClick={() => pages.onStep(1)} />
        </div>
      )}
      {none && snippet && <blockquote className="reader__find-snippet">{snippet}</blockquote>}
      <IconButton className="reader__find-close" size="sm" label="Hide" icon={<X size={14} />} onClick={onClose} />
    </div>
  );
}

/**
 * The reader's own find (Ctrl+F): a field for the words, one count for the whole book ("3 of 47",
 * growing while the book is searched) with the moves between the matches, and how the search is
 * going. `focus` changes each time Ctrl+F is pressed, to put the cursor back in the field.
 */
export function BookFindBar({
  value,
  onChange,
  onSubmit,
  focus,
  count,
  message,
  onStep,
  onClose,
}: {
  value: string;
  onChange: (v: string) => void;
  /** Enter (1) or Shift+Enter (-1): search for new words, or go on to the next or previous match. */
  onSubmit: (dir: 1 | -1) => void;
  focus: number;
  /** "3 of 47", or null before any match was found. */
  count: string | null;
  /** How the search is going, or that it found nothing. */
  message: string | null;
  /** To the next or previous match; null when there is none to go to. */
  onStep: ((dir: 1 | -1) => void) | null;
  onClose: () => void;
}) {
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => {
    field.current?.focus();
    field.current?.select();
  }, [focus]);
  return (
    <div className="reader__find" role="search">
      <div className="reader__find-row">
        <Search size={14} aria-hidden />
        <input
          ref={field}
          type="search"
          className="reader__find-input"
          aria-label="Find in this book"
          placeholder="Find in this book"
          value={value}
          onChange={(e) => onChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === "F3") {
              e.preventDefault();
              onSubmit(e.shiftKey ? -1 : 1);
            } else if (e.key === "Escape") {
              // Esc closes the find, not the reader.
              e.preventDefault();
              onClose();
            } else if ((e.key === "ArrowDown" || e.key === "ArrowUp") && onStep) {
              e.preventDefault();
              onStep(e.key === "ArrowDown" ? 1 : -1);
            }
          }}
        />
        <span className="reader__find-count" aria-live="polite">{count}</span>
        <IconButton size="sm" label="Previous match" shortcut="⇧↵" icon={<ChevronUp size={15} />} disabled={!onStep} onClick={() => onStep?.(-1)} />
        <IconButton size="sm" label="Next match" shortcut="↵" icon={<ChevronDown size={15} />} disabled={!onStep} onClick={() => onStep?.(1)} />
      </div>
      {message && (
        <p className="reader__find-note" role="status">
          {message}
        </p>
      )}
      <IconButton className="reader__find-close" size="sm" label="Close" icon={<X size={14} />} onClick={onClose} />
    </div>
  );
}

/** The matches of one PDF page drawn over it; they scale with the page (fractions of its size). */
export function PageHits({ matches, current }: { matches: PageMatch[]; current: number }) {
  return (
    <div className="reader__hits" aria-hidden>
      {matches.map((m, i) =>
        m.rects.map((r, j) => <span key={`${i}-${j}`} className={["reader__hit", i === current && "is-current"].filter(Boolean).join(" ")} style={rectStyle(r)} />),
      )}
    </div>
  );
}
