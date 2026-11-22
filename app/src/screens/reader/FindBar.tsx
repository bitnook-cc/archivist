import { ChevronDown, ChevronUp, Info, Search, X } from "lucide-react";
import type { PageMatch } from "../../api";
import { IconButton } from "../../ui";
import { findSummary, NEWER_VERSION, rectStyle } from "./find";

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
      {none && snippet && <blockquote className="reader__find-snippet">{snippet}</blockquote>}
      <IconButton className="reader__find-close" size="sm" label="Hide" icon={<X size={14} />} onClick={onClose} />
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
