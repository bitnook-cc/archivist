// The reading status at a glance: a tick for read or watched, a half circle for begun.
import { Check } from "lucide-react";
import type { ItemSummary, ReadingStatus } from "../../api";
import { hasReading, isVideo, readingText, readingWords } from "../../lib/format";
import type { MenuEntry } from "../../ui";

export function ReadMark({ item }: { item: ItemSummary }) {
  if (item.reading === "unmarked" || !item.reading || !hasReading(item)) return null;
  const done = item.reading === "read";
  return (
    <span className={["read-mark", done ? "read-mark--done" : "read-mark--started"].join(" ")} title={readingText(item) ?? undefined}>
      {done && <Check size={11} strokeWidth={3.5} />}
    </span>
  );
}

export const STATUSES: ReadingStatus[] = ["read", "reading", "unmarked"];

/** "Mark as read / reading / not started" for menus; nothing when none of `items` has a status. */
export function markEntries(items: Pick<ItemSummary, "formats" | "reading">[], video: boolean, mark: (r: ReadingStatus) => void): MenuEntry[] {
  const some = items.filter((i) => hasReading(i));
  if (!some.length) return [];
  const words = readingWords(video);
  return STATUSES.filter((s) => some.some((i) => i.reading !== s)).map((s) => ({ label: `Mark as ${words[s].toLowerCase()}`, onSelect: () => mark(s) }));
}

/** Whether these items are watched rather than read. */
export const areVideos = (items: Pick<ItemSummary, "formats">[], fallback: boolean) => (items.length ? items.every(isVideo) : fallback);
