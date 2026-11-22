// "Inside books" (indexing design §2.2): pages that contain the words, grouped by book, best first.
// A hit opens the file that matched at that page, with the words marked; the arrow keys move
// through the hits and Enter opens one.
import { useQuery } from "@tanstack/react-query";
import { BookOpen, CloudOff, FileSearch, FolderSearch, Info, SearchX, TextSearch, TriangleAlert } from "lucide-react";
import { useRef, useState, type KeyboardEvent } from "react";
import { api, type InsideBook, type InsidePage, type InsideQuery, type ReadingStatus } from "../../api";
import { libKey } from "../../api/queries";
import { plural } from "../../lib/format";
import { useReader } from "../../state/reader";
import { useUI } from "../../state/store";
import { Badge, Button, ContextMenu, EmptyState, Loading, Select, Spinner, toast } from "../../ui";

const reveal = (path: string) => api.revealPath(path).catch((e) => toast({ tone: "error", title: "Couldn’t show the file", description: String(e) }));
import { fileName, hitKey, hitTarget, insideQueryFor, matchesLabel, pageLabel, placeText, severalFiles, snippetParts } from "./inside";

const READING: { value: ReadingStatus | ""; label: string }[] = [
  { value: "", label: "Any reading status" },
  { value: "unmarked", label: "Not started" },
  { value: "reading", label: "Reading" },
  { value: "read", label: "Read" },
];

const useInside = (q: InsideQuery, enabled = true) => {
  const root = useUI((s) => s.library?.root ?? "");
  return useQuery({
    queryKey: [...libKey(root), "inside", q],
    queryFn: () => api.searchInside(q),
    enabled: enabled && !!q.text,
  });
};

/** Focus the first hit (the search box's Down arrow). */
export function focusFirstHit() {
  document.querySelector<HTMLElement>(".inside [data-hit]")?.focus();
}

export function InsideResults() {
  const text = useUI((s) => s.insideQuery);
  const reading = useUI((s) => s.insideReading);
  const setReading = useUI((s) => s.setInsideReading);
  const view = useUI((s) => s.view);
  const filters = useUI((s) => s.filters);
  const clearFilters = useUI((s) => s.clearFilters);
  const openSettings = useUI((s) => s.openSettings);
  const query = insideQueryFor(view, filters, text, reading);
  const found = useInside(query);
  const listRef = useRef<HTMLDivElement>(null);

  if (!text)
    return (
      <EmptyState icon={<TextSearch size={26} />} title="Search inside your books">
        Type a few words and press Enter. Archivist finds the pages they’re on.
      </EmptyState>
    );
  if (found.isLoading) return <Loading label="Searching inside your books…" />;
  if (found.isError)
    return (
      <EmptyState icon={<TriangleAlert size={26} />} title="Couldn’t search inside your books" action={<Button onClick={() => found.refetch()}>Try again</Button>}>
        {String(found.error).replace(/^Error: /, "")}
      </EmptyState>
    );
  const data = found.data;
  if (!data) return null;
  if (data.state === "off")
    return (
      <EmptyState
        icon={<FileSearch size={26} />}
        title="Search inside files is off"
        action={
          <Button variant="primary" onClick={() => openSettings("search")}>
            Open Settings
          </Button>
        }
      >
        Turn it on in Settings to search the text of your PDFs and eBooks. Archivist reads each file once, on this computer.
      </EmptyState>
    );

  // Up / Down (Home / End) move through the hits; Enter or Space opens one (they are buttons).
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const hits = Array.from(listRef.current?.querySelectorAll<HTMLElement>("[data-hit]") ?? []);
    const next = hitKey(e.key, hits.indexOf(document.activeElement as HTMLElement), hits.length);
    if (next == null || e.altKey || e.ctrlKey || e.metaKey) return;
    e.preventDefault();
    hits[next]?.focus();
  };

  return (
    <div className="inside" aria-busy={found.isFetching}>
      <div className="inside__bar">
        <span className="inside__count" role="status">
          {data.books.length ? `${data.moreBooks ? "More than " : ""}${plural(data.books.length, "book")}` : ""}
          {found.isFetching && <Spinner size={12} label="Searching" />}
        </span>
        <Select
          className="inside__reading"
          aria-label="Reading status"
          value={reading ?? ""}
          onChange={(e) => setReading((e.target.value || null) as ReadingStatus | null)}
          options={READING}
        />
      </div>
      {data.corrections.length > 0 && (
        <p className="inside__note">
          <Info size={14} aria-hidden /> Searched for {data.corrections.map((c, i) => (
            <span key={c.from}>
              {i > 0 && ", "}“<b>{c.to}</b>” instead of “{c.from}”
            </span>
          ))}
          .
        </p>
      )}
      {data.indexing && (
        <p className="inside__note">
          <Info size={14} aria-hidden />
          {data.indexing.eligible > 0
            ? `Still reading the text of your books (${data.indexing.indexed.toLocaleString()} of ${data.indexing.eligible.toLocaleString()} files). Some pages can’t be found yet.`
            : "Still reading the text of your books. Some pages can’t be found yet."}
        </p>
      )}
      {data.books.length === 0 ? (
        filters.length > 0 || reading ? (
          <EmptyState
            compact
            icon={<SearchX size={26} />}
            title={`No pages with “${data.query || text}” here`}
            action={
              <Button
                onClick={() => {
                  clearFilters();
                  setReading(null);
                }}
              >
                Clear filters
              </Button>
            }
          >
            Try without the filters, or with fewer words.
          </EmptyState>
        ) : (
          <EmptyState compact icon={<SearchX size={26} />} title={`No pages with “${data.query || text}”`}>
            Check the spelling, or try fewer words.
          </EmptyState>
        )
      ) : (
        <div ref={listRef} className="inside__scroll" onKeyDown={onKeyDown}>
          <ol className="inside__books" aria-label={`Books with “${data.query}”`}>
            {data.books.map((b) => (
              <BookResult key={b.itemUid} book={b} query={query} understood={data.query} />
            ))}
          </ol>
          {data.moreBooks && <p className="inside__more">Showing the best {plural(data.books.length, "book")}. Add a word or a filter to narrow it down.</p>}
        </div>
      )}
    </div>
  );
}

function BookResult({ book, query, understood }: { book: InsideBook; query: InsideQuery; understood: string }) {
  const [more, setMore] = useState(false);
  const all = useInside({ ...query, itemUid: book.itemUid, books: 1, pagesPerBook: 100 }, more);
  const fetched = all.data?.state === "results" ? all.data.books[0] : undefined;
  const pages = more && fetched ? fetched.pages : book.pages;
  const named = severalFiles(pages);
  const place = placeText(book.place);
  return (
    <li className="inside-book">
      <div className="inside-book__head">
        <h3 className="inside-book__title">{book.title}</h3>
        {place && <span className="inside-book__place">{place}</span>}
        {book.onlineOnly && (
          <Badge tone="neutral" icon={<CloudOff size={11} />} className="inside-book__badge">
            online-only
          </Badge>
        )}
      </div>
      <ul className="inside-book__hits">
        {pages.map((p) => (
          <li key={p.citation.cite}>
            <Hit book={book} page={p} query={understood} named={named} />
          </li>
        ))}
      </ul>
      {book.morePages && !more && (
        <button type="button" className="link inside-book__more" onClick={() => setMore(true)}>
          More in this book
        </button>
      )}
      {more && all.isLoading && <Spinner size={12} label="Loading more pages" />}
      {more && fetched?.morePages && <p className="inside-book__note">The first {plural(fetched.pages.length, "page")} are shown.</p>}
    </li>
  );
}

function Hit({ book, page, query, named }: { book: InsideBook; page: InsidePage; query: string; named: boolean }) {
  const open = () => useReader.getState().openContent(hitTarget(book, page, query), book.title);
  const file = page.path ? fileName(page.path) : null;
  const where = [pageLabel(page.citation), matchesLabel(page.matches)];
  return (
    <ContextMenu
      entriesFor={() => [
        { label: "Open at this page", icon: <BookOpen size={15} />, onSelect: open },
        ...(page.path
          ? [{ label: "Show in folder", icon: <FolderSearch size={15} />, onSelect: () => void reveal(page.path!) }]
          : []),
      ]}
    >
    <button type="button" className="inside-hit" data-hit onClick={open} aria-label={`${book.title}, ${where.join(", ")}`}>
      <span className="inside-hit__meta">
        <span className="inside-hit__page">{where[0]}</span>
        <span>{where[1]}</span>
        {named && file && <span className="inside-hit__file">{file}</span>}
        {page.onlineOnly && !book.onlineOnly && <span className="inside-hit__file">online-only</span>}
        {page.copies > 1 && <span className="inside-hit__file">also in {plural(page.copies - 1, "other place")}</span>}
        {page.heading && <span className="inside-hit__heading">{page.heading}</span>}
      </span>
      <span className="inside-hit__snippet">
        {snippetParts(page.snippet, page.highlights).map((part, i) => (part.match ? <b key={i}>{part.text}</b> : <span key={i}>{part.text}</span>))}
      </span>
    </button>
    </ContextMenu>
  );
}
