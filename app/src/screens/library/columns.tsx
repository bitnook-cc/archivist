// The list's columns, by the kind of library: what tells its items apart, and nothing that is
// empty or the same in every row.
import type { ReactNode } from "react";
import type { ItemSort, ItemSummary } from "../../api";
import { dayText, factsOf, formatBadge, formatBytes, hasReading, itemLabel, readingText, runtimeText, showPath, statusOf } from "../../lib/format";
import { Badge, Truncate } from "../../ui";
import { ReadMark } from "./ReadMark";

export interface ListContext {
  kind: string;
  /** Archivist organizes this library (places and statuses mean something). */
  organize: boolean;
  /** Inside a show: its name isn't repeated. */
  inShow: boolean;
}

export interface Column {
  id: string;
  label: string;
  /** Clicking the heading sorts by this. */
  sort?: ItemSort;
  /** Numbers are set to the right. */
  num?: boolean;
  width: string;
  /** Shown only when the list is at least this wide. */
  from?: number;
  render: (item: ItemSummary, ctx: ListContext) => ReactNode;
}

const muted = (text: string | undefined) => <Truncate className="table__muted">{text || "—"}</Truncate>;

const title: Column = { id: "title", label: "Title", sort: "title", width: "minmax(140px, 2.2fr)", render: (it, ctx) => <Truncate>{itemLabel(it, ctx.kind, ctx.inShow).title}</Truncate> };
const show: Column = { id: "show", label: "Show", width: "minmax(110px, 1.3fr)", render: (it) => <Truncate>{factsOf(it).show || "—"}</Truncate> };
const episode: Column = { id: "episode", label: "Episode", width: "84px", render: (it) => muted(factsOf(it).code) };
const author: Column = { id: "author", label: "Author", width: "minmax(100px, 1.4fr)", render: (it) => muted(factsOf(it).author) };
/** Where it is: its place while Archivist organizes, else its folder on disk. */
const location: Column = {
  id: "location",
  label: "Location",
  width: "minmax(72px, 2fr)",
  render: (it, ctx) => muted(ctx.organize || !it.folder ? it.path.map((n) => n.name).join(" › ") : showPath(it.folder).split("/").join(" › ")),
};
const type: Column = {
  id: "type",
  label: "Type",
  width: "72px",
  render: (it) => {
    const format = formatBadge(it.formats);
    return (
      <span className={["table__type", "table__muted", format?.title && "is-noted"].filter(Boolean).join(" ")} title={format?.title ?? undefined}>
        {format?.label ?? "—"}
      </span>
    );
  },
};
const year: Column = { id: "year", label: "Year", sort: "year", num: true, width: "56px", from: 680, render: (it) => <span className="table__num table__muted">{factsOf(it).year ?? "—"}</span> };
const size: Column = { id: "size", label: "Size", sort: "size", num: true, width: "72px", from: 780, render: (it) => <span className="table__num table__muted">{formatBytes(it.size)}</span> };
const runtime: Column = { id: "runtime", label: "Running time", num: true, width: "92px", from: 620, render: (it) => <span className="table__num table__muted">{runtimeText(factsOf(it).runtime) || "—"}</span> };
const quality: Column = { id: "quality", label: "Quality", width: "68px", from: 540, render: (it) => muted(factsOf(it).quality) };
const aired: Column = { id: "aired", label: "Aired", sort: "aired", width: "96px", from: 560, render: (it) => muted(dayText(factsOf(it).aired) || factsOf(it).year) };

const reading = (label: string): Column => ({
  id: "reading",
  label,
  width: "84px",
  render: (it) =>
    !hasReading(it) || !readingText(it) ? null : (
      <span className="table__reading table__muted">
        <ReadMark item={it} />
        <span className={it.reading === "read" ? "sr-only" : undefined}>{readingText(it)}</span>
      </span>
    ),
});
const status: Column = {
  id: "status",
  label: "Status",
  width: "118px",
  from: 480,
  render: (it) => {
    const s = statusOf(it.status);
    return it.missing ? <Badge tone="danger">Missing</Badge> : <Badge tone={s.tone}>{s.label}</Badge>;
  },
};

/** The columns of a list. */
export function columnsFor({ kind, organize, inShow }: ListContext): Column[] {
  const place = organize ? [status] : [];
  switch (kind) {
    case "movies":
      return [title, { ...year, from: 0 }, runtime, quality, reading("Watched"), ...place, size];
    case "tv":
      return inShow ? [{ ...episode, width: "118px" }, title, aired, runtime, reading("Watched"), ...place] : [show, episode, title, aired, reading("Watched"), ...place];
    case "books":
      return [title, organize ? location : author, type, year, reading("Read"), ...place, size];
    default:
      return [title, location, type, year, reading("Read"), ...place, size];
  }
}
