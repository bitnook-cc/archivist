import { CheckCircle2, Clock, Copy, EyeOff, FileQuestion, FolderOpen, FolderSearch, LayoutGrid, List, RefreshCw, SearchX, Sparkles, Tags, Trash2, TriangleAlert, Wand2, X } from "lucide-react";
import { forwardRef, useMemo } from "react";
import { api } from "../../api";
import { useFolders, useSettings, useShows, useStats, useTree } from "../../api/queries";
import { listWords, plural, pluralType, showPath } from "../../lib/format";
import { presetMeta } from "../../lib/presets";
import { mod, useBusy, useUI, type SearchScope, type View } from "../../state/store";
import { Button, DropdownMenu, EmptyState, IconButton, Loading, SearchField, Segmented, toast, Tooltip, Truncate, Toolbar } from "../../ui";
import { folderEntries } from "./LibraryFolders";
import { ItemGrid } from "./ItemGrid";
import { ItemTable } from "./ItemTable";
import { ScanBanner } from "./ScanBanner";
import { SelectionBar } from "./CloudActions";
import { AskAllButton, AskLookupsButton } from "./AskLookups";
import { LookupHint } from "./LookupBanner";
import { AssistantHint } from "./AssistantHint";
import { useItemList, useOnShows, useSearchScope } from "./useItemList";
import type { ListContext } from "./columns";
import { openItem } from "./openItem";
import { seasonGroups } from "./SeasonHead";
import { ShowsView } from "./ShowsView";
import { SortMenu } from "./SortMenu";
import { focusFirstHit, InsideResults } from "./InsideResults";
import { askRemoveMissing } from "./RemoveMissing";

const EMPTY: string[] = [];

const LIST_TITLES: Record<string, string> = {
  all: "All items",
  recent: "Recent",
  review: "Needs review",
  matched: "Matched automatically",
  unsorted: "Unsorted",
  duplicates: "Duplicates",
  missing: "Missing files",
};

export function useViewTitle(view: View) {
  const tree = useTree();
  if (view.kind === "list") return LIST_TITLES[view.list];
  if (view.kind === "history") return "History";
  if (view.kind === "shows") return "Shows";
  if (view.kind === "show") return view.season == null ? view.name : `${view.name}, ${view.season || "Episodes"}`;
  if (view.kind === "folder") return showPath(view.path).split("/").pop() || "Library folder";
  return tree.data?.nodes.find((n) => n.id === view.path[view.path.length - 1])?.name ?? "…";
}

export const BrowseView = forwardRef<HTMLInputElement>(function BrowseView(_props, searchRef) {
  const view = useUI((s) => s.view);
  const viewMode = useUI((s) => s.viewMode);
  const setViewMode = useUI((s) => s.setViewMode);
  const search = useUI((s) => s.search);
  const setSearch = useUI((s) => s.setSearch);
  const scope = useSearchScope();
  const setScope = useUI((s) => s.setSearchScope);
  const searchInside = useUI((s) => s.searchInside);
  const inside = scope === "inside";
  const openSheet = useUI((s) => s.openSheet);
  const go = useUI((s) => s.go);
  const scan = useUI((s) => s.scan);
  const stats = useStats();
  const busy = useBusy();
  const title = useViewTitle(view);
  const list = useItemList();
  const onShows = useOnShows();
  const kind = useUI((s) => s.library?.kind ?? "custom");
  const extensions = useUI((s) => s.library?.extensions ?? EMPTY);
  const shows = useShows(kind === "tv");
  const filters = useUI((s) => s.filters);
  const removeFilter = useUI((s) => s.removeFilter);
  const clearFilters = useUI((s) => s.clearFilters);

  const scanNotice = useUI((s) => s.scanNotice);
  const lookup = useUI((s) => s.lookup);
  const lookupDone = useUI((s) => s.lookupDone);
  // Off, files stay where they are: reviewing is there, but nothing asks for it.
  const organize = useUI((s) => s.library?.organize ?? false);
  // Movies and episodes have no text to search; nor has a library of comics without PDFs.
  const searchable = stats.data?.searchable !== 0;
  const inShow = view.kind === "show" && view.key !== "";
  const context: ListContext = useMemo(() => ({ kind, organize, inShow }), [kind, organize, inShow]);
  const groups = useMemo(() => {
    if (view.kind !== "show" || !view.key) return undefined;
    const show = shows.data?.find((s) => s.key === view.key);
    return seasonGroups(list.items, show ?? { key: view.key, name: view.name });
  }, [view, list.items, shows.data]);
  const hiddenTypes = useUI((s) => s.library?.hiddenTypes ?? EMPTY);
  const showHidden = useUI((s) => s.showHiddenTypes);
  const setShowHidden = useUI((s) => s.setShowHiddenTypes);
  const nudge = organize && (stats.data?.review ?? 0) > 0 && !busy && view.kind === "list" && view.list === "all" && !search && !inside;
  const ready = organize ? (stats.data?.toOrganize ?? 0) + (stats.data?.accepted ?? 0) : 0;
  const missingList = view.kind === "list" && view.list === "missing" && !search && !inside && list.total > 0;
  const episodes = view.kind === "show" && view.key !== "";
  const count = plural(list.total, episodes ? "episode" : "item");
  const label = `${title}, ${count}`;

  const body = useMemo(() => {
    const nothing = <ViewEmpty view={view} scanning={!!scan} organize={organize} review={stats.data?.review ?? 0} kind={kind} extensions={extensions} />;
    if (onShows) return <ShowsView empty={nothing} />;
    if (list.isLoading) return <Loading label="Loading items…" />;
    if (list.isError)
      return (
        <EmptyState icon={<TriangleAlert size={26} />} title="Couldn't load items" action={<Button onClick={() => list.refetch()}>Try again</Button>}>
          {String(list.error)}
        </EmptyState>
      );
    if (!list.items.length) {
      if (filters.length)
        return (
          <EmptyState icon={<Tags size={26} />} title="Nothing matches these filters" action={<Button onClick={clearFilters}>Clear filters</Button>}>
            {search.trim() ? "Try fewer filters, or a shorter search." : "Try fewer filters, or look in All items."}
          </EmptyState>
        );
      if (search.trim())
        return (
          <EmptyState icon={<SearchX size={26} />} title={`No matches for “${search.trim()}”`} action={<Button onClick={() => setSearch("")}>Clear search</Button>}>
            Try a shorter word, or search in All items.
          </EmptyState>
        );
      return nothing;
    }
    // Keyed by the query: a new view or search starts at the top (F7).
    const key = JSON.stringify(list.query);
    const List = viewMode === "grid" ? ItemGrid : ItemTable;
    return <List key={key} items={list.items} context={context} groups={groups} onActivate={openItem} loadMoreNear={list.loadMoreNear} label={label} />;
  }, [list, search, viewMode, label, view, scan, setSearch, filters.length, clearFilters, organize, onShows, context, groups, stats.data?.review, kind, extensions]);

  return (
    <>
      <Toolbar>
        <div className="toolbar__title">
          <Truncate as="h1">{title}</Truncate>
          {view.kind === "folder" && view.path.includes("/") && <span className="toolbar__count">{showPath(view.path).split("/").slice(0, -1).join(" › ")}</span>}
          {onShows && !inside && !!shows.data?.length && <span className="toolbar__count">{plural(shows.data.filter((s) => s.key).length, "show")}</span>}
          {!onShows && !list.isLoading && !inside && <span className="toolbar__count">{count}</span>}
        </div>
        {/* The primary action appears only when there is something to organize: left of the other controls, so none of them moves. */}
        {ready > 0 && (
          <Tooltip content={busy ? "You can organize as soon as Archivist has finished looking through your files." : `${plural(ready, "item")} ready to move into place`}>
            <span>
              <Button variant="primary" icon={<Wand2 size={15} />} disabled={busy} onClick={() => openSheet("organize")}>
                Organize…
              </Button>
            </span>
          </Tooltip>
        )}
        <SearchField
          ref={searchRef}
          className="toolbar__search"
          value={search}
          onChange={(v) => {
            setSearch(v);
            if (inside && !v.trim()) searchInside("");
          }}
          onKeyDown={(e) => {
            // Inside files: Enter searches, Down moves into the results.
            if (!inside) return;
            if (e.key === "Enter") {
              e.preventDefault();
              searchInside(search);
            } else if (e.key === "ArrowDown") {
              e.preventDefault();
              focusFirstHit();
            }
          }}
          placeholder={inside ? "Search inside files" : view.kind === "shows" || (view.kind === "list" && view.list === "all") ? "Search library" : `Search ${title}`}
          shortcut={`${mod}F`}
        />
        {searchable && (
          <Segmented<SearchScope>
            label="Search in"
            size="sm"
            value={scope}
            onChange={setScope}
            options={[
              { value: "titles", label: "Titles" },
              { value: "inside", label: "Inside files" },
            ]}
          />
        )}
        {!inside && !onShows && view.kind !== "show" && !(view.kind === "list" && view.list === "recent") && <SortMenu kind={kind} />}
        {!inside && !onShows && (
          <Segmented
            label="View as"
            value={viewMode}
            onChange={setViewMode}
            options={[
              { value: "grid", label: "Grid", icon: <LayoutGrid size={15} />, iconOnly: true },
              { value: "list", label: "List", icon: <List size={15} />, iconOnly: true },
            ]}
          />
        )}
        {/* History and Settings live in the sidebar; only the one action that belongs here stays. */}
        <IconButton
          label={scan ? "Checking for changes…" : "Scan for changes"}
          icon={<RefreshCw size={16} />}
          disabled={!!scan}
          onClick={() => api.scanStart().catch((e) => toast({ tone: "error", title: "Couldn’t start a scan", description: String(e) }))}
        />
        {/* Unsorted items: ask the allowed look-ups (all loaded rows, else every undecided item). */}
        {view.kind === "list" && view.list === "unsorted" && !search && list.total > 0 && (
          list.items.length >= list.total ? (
            <AskLookupsButton scope={{ kind: "items", uids: list.items.map((i) => i.uid) }} count={list.total} />
          ) : (
            <AskLookupsButton scope={{ kind: "inbox" }} count={(stats.data?.unsorted ?? 0) + (stats.data?.review ?? 0)} />
          )
        )}
        {/* The whole library, filed items too. Some of them: select them. */}
        {!search && !inside && !filters.length && (view.kind === "shows" || (view.kind === "list" && view.list === "all")) && <AskAllButton count={stats.data?.all ?? 0} />}
        {view.kind === "folder" && <FolderTagMenu path={view.path} />}
        {/* Missing files: forget them all at once (each one is also in its right-click menu). */}
        {missingList && (
          <Button variant="secondary" icon={<Trash2 size={15} />} disabled={busy} onClick={() => askRemoveMissing({ count: stats.data?.missing ?? list.total })}>
            Remove all…
          </Button>
        )}
      </Toolbar>
      {filters.length > 0 && (
        <div className="filter-bar" role="region" aria-label="Filters">
          <span className="filter-bar__label">Showing items with</span>
          {filters.map((f) => (
            <span key={f.key} className="filter-chip">
              <span className="filter-chip__text">
                <span className="filter-chip__group">{f.facetLabel}:</span> {f.label}
              </span>
              <button type="button" className="filter-chip__remove" aria-label={`Stop filtering by ${f.facetLabel} ${f.label}`} onClick={() => removeFilter(f.key)}>
                <X size={12} />
              </button>
            </span>
          ))}
          {filters.length > 1 && (
            <button type="button" className="link filter-bar__clear" onClick={clearFilters}>
              Clear
            </button>
          )}
        </div>
      )}
      {hiddenTypes.length > 0 && !inside && (
        <div className="hidden-types" role="status">
          <EyeOff size={13} aria-hidden />
          <span>{showHidden ? "Showing every type of item." : `${listWords(hiddenTypes.map(pluralType))} are hidden.`}</span>
          <button type="button" className="link" onClick={() => setShowHidden(!showHidden)}>
            {showHidden ? "Hide them again" : "Show them"}
          </button>
        </div>
      )}
      <ScanBanner />
      <SelectionBar />
      {/* Not while a scan runs: reviewing waits for it anyway, and one bar at a time is calmer. */}
      {nudge && (
        <div className="review-nudge">
          <Sparkles size={15} />
          <span>
            {plural(stats.data!.review, "item")} {stats.data!.review === 1 ? "has" : "have"} a suggested place and {stats.data!.review === 1 ? "needs" : "need"} your OK.
          </span>
          <Button size="sm" variant="secondary" onClick={() => go({ kind: "list", list: "review" })}>
            Review now
          </Button>
        </div>
      )}
      {/* The look-up hint waits until no other bar is showing (the scan banner wins). */}
      {organize && !nudge && !scan && !scanNotice && !lookup && !lookupDone?.result && <LookupHint />}
      {!nudge && !scan && !scanNotice && !lookup && !lookupDone?.result && <AssistantHint />}
      <div className="browse__body">{inside ? <InsideResults /> : body}</div>
    </>
  );
});

/** A folder's "Tag…": tag everything in it, or each subfolder by its name. */
function FolderTagMenu({ path }: { path: string }) {
  const folders = useFolders();
  const settings = useSettings();
  const hasChildren = (folders.data ?? []).some((f) => f.path.startsWith(`${path}/`));
  return (
    <DropdownMenu
      align="end"
      trigger={
        <Button variant="secondary" icon={<Tags size={15} />}>
          Tag…
        </Button>
      }
      items={folderEntries(path, hasChildren, settings.data)}
    />
  );
}

/** "MKV, MP4, AVI and 6 more". */
export function extensionWords(extensions: string[], shown = 5): string {
  const names = extensions.map((e) => e.toUpperCase());
  return listWords(names.length > shown + 1 ? [...names.slice(0, shown), `${names.length - shown} more`] : names);
}

function ViewEmpty({ view, scanning, organize, review, kind, extensions }: { view: View; scanning: boolean; organize: boolean; review: number; kind: string; extensions: string[] }) {
  if (scanning)
    return (
      <EmptyState icon={<FolderSearch size={26} />} title="Archivist is looking through your files">
        Items appear here as they’re found. A big folder can take a few minutes.{" "}
        {organize ? "When it’s done, you’ll check where everything goes." : "When it’s done, you can search them."}
      </EmptyState>
    );
  if (view.kind === "list" || view.kind === "shows") {
    switch (view.kind === "list" ? view.list : "all") {
      case "unsorted":
        return (
          <EmptyState icon={<CheckCircle2 size={26} />} title="Nothing unsorted">
            {review > 0 ? `${plural(review, "item")} ${review === 1 ? "is" : "are"} waiting for review.` : "Every item has a place."}
          </EmptyState>
        );
      case "matched":
        return <EmptyState icon={<CheckCircle2 size={26} />} title="Nothing matched yet">Items a look-up or the file itself names for sure get their place by themselves. You’ll find them here.</EmptyState>;
      case "recent":
        return <EmptyState icon={<Clock size={26} />} title="Nothing read yet">Books, comics and maps you open show up here, the latest first.</EmptyState>;
      case "duplicates":
        return <EmptyState icon={<Copy size={26} />} title="No duplicates">When the same file shows up twice, you’ll find it here.</EmptyState>;
      case "missing":
        return <EmptyState icon={<FileQuestion size={26} />} title="No missing files">Files moved or deleted outside Archivist will show up here.</EmptyState>;
      default:
        return (
          <EmptyState
            icon={<FolderOpen size={26} />}
            title={kind === "tv" ? "No episodes found" : kind === "movies" ? "No movies found" : "This library is empty"}
            action={<Button variant="primary" icon={<RefreshCw size={15} />} onClick={() => api.scanStart().catch(() => undefined)}>Scan for files</Button>}
          >
            {extensions.length > 0
              ? `This is a ${presetMeta(kind).noun} library: it lists ${extensionWords(extensions)} files. Copy some into its folder and scan, or create another library for other kinds of files.`
              : "Copy some files into the library folder, then scan to bring them in."}
          </EmptyState>
        );
    }
  }
  return <EmptyState icon={<FolderOpen size={26} />} title="Nothing here yet">Items you organize into this folder will appear here.</EmptyState>;
}
