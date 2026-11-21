import { CheckCircle2, Copy, FileQuestion, FolderOpen, LayoutGrid, List, MoreHorizontal, PanelRight, RefreshCw, SearchX, Settings, Sparkles, TriangleAlert, Wand2, History } from "lucide-react";
import { forwardRef, useCallback, useMemo } from "react";
import { api, type ItemSummary } from "../../api";
import { useStats, useTree } from "../../api/queries";
import { plural } from "../../lib/format";
import { mod, useBusy, useUI, type View } from "../../state/store";
import { Button, DropdownMenu, EmptyState, IconButton, Loading, SearchField, Segmented, toast, Tooltip, Truncate, Toolbar } from "../../ui";
import { ItemGrid } from "./ItemGrid";
import { ItemTable } from "./ItemTable";
import { ScanBanner } from "./ScanBanner";
import { useItemList } from "./useItemList";

const LIST_TITLES: Record<string, string> = {
  all: "All items",
  review: "Needs review",
  unsorted: "Unsorted",
  duplicates: "Duplicates",
  missing: "Missing files",
};

export function useViewTitle(view: View) {
  const tree = useTree();
  if (view.kind === "list") return LIST_TITLES[view.list];
  if (view.kind === "history") return "History";
  return tree.data?.nodes.find((n) => n.id === view.id)?.name ?? "…";
}

export const BrowseView = forwardRef<HTMLInputElement>(function BrowseView(_props, searchRef) {
  const view = useUI((s) => s.view);
  const viewMode = useUI((s) => s.viewMode);
  const setViewMode = useUI((s) => s.setViewMode);
  const inspectorOpen = useUI((s) => s.inspectorOpen);
  const toggleInspector = useUI((s) => s.toggleInspector);
  const search = useUI((s) => s.search);
  const setSearch = useUI((s) => s.setSearch);
  const openSheet = useUI((s) => s.openSheet);
  const go = useUI((s) => s.go);
  const scan = useUI((s) => s.scan);
  const stats = useStats();
  const busy = useBusy();
  const title = useViewTitle(view);
  const list = useItemList();

  const activate = useCallback((it: ItemSummary) => {
    api
      .itemGet(it.uid)
      .then((full) => {
        const f = full.files.find((x) => x.preferred) ?? full.files[0];
        if (f) return api.openPath(f.path);
      })
      .catch((e) => toast({ tone: "error", title: "Couldn't open the file", description: String(e) }));
  }, []);

  const ready = (stats.data?.toOrganize ?? 0) + (stats.data?.accepted ?? 0);
  const label = `${title}, ${plural(list.total, "item")}`;

  const body = useMemo(() => {
    if (list.isLoading) return <Loading label="Loading items…" />;
    if (list.isError)
      return (
        <EmptyState icon={<TriangleAlert size={26} />} title="Couldn't load items" action={<Button onClick={() => list.refetch()}>Try again</Button>}>
          {String(list.error)}
        </EmptyState>
      );
    if (!list.items.length) {
      if (search.trim())
        return (
          <EmptyState icon={<SearchX size={26} />} title={`No matches for “${search.trim()}”`} action={<Button onClick={() => setSearch("")}>Clear search</Button>}>
            Try a shorter word, or search in All items.
          </EmptyState>
        );
      return <ViewEmpty view={view} scanning={!!scan} />;
    }
    // Keyed by the query: a new view or search starts at the top (F7).
    const key = JSON.stringify(list.query);
    return viewMode === "grid" ? (
      <ItemGrid key={key} items={list.items} onActivate={activate} loadMoreNear={list.loadMoreNear} label={label} />
    ) : (
      <ItemTable key={key} items={list.items} onActivate={activate} loadMoreNear={list.loadMoreNear} label={label} />
    );
  }, [list, search, viewMode, activate, label, view, scan, setSearch]);

  return (
    <>
      <Toolbar>
        <div className="toolbar__title">
          <Truncate as="h1">{title}</Truncate>
          {!list.isLoading && <span className="toolbar__count">{plural(list.total, "item")}</span>}
        </div>
        <SearchField
          ref={searchRef}
          className="toolbar__search"
          value={search}
          onChange={setSearch}
          placeholder={view.kind === "list" && view.list === "all" ? "Search library" : `Search ${title}`}
          shortcut={`${mod}F`}
        />
        <Segmented
          label="View as"
          value={viewMode}
          onChange={setViewMode}
          options={[
            { value: "grid", label: "Grid", icon: <LayoutGrid size={15} />, iconOnly: true },
            { value: "list", label: "List", icon: <List size={15} />, iconOnly: true },
          ]}
        />
        <IconButton label={inspectorOpen ? "Hide details" : "Show details"} icon={<PanelRight size={17} />} active={inspectorOpen} onClick={() => toggleInspector()} shortcut={`${mod}I`} />
        <DropdownMenu
          trigger={<IconButton label="More" icon={<MoreHorizontal size={17} />} />}
          items={[
            { label: "Scan for changes", icon: <RefreshCw size={15} />, onSelect: () => api.scanStart().catch((e) => toast({ tone: "error", title: "Couldn't start a scan", description: String(e) })), disabled: !!scan },
            { label: "History", icon: <History size={15} />, onSelect: () => go({ kind: "history" }) },
            { label: "Library settings…", icon: <Settings size={15} />, shortcut: `${mod},`, onSelect: () => openSheet("settings") },
          ]}
        />
        <Tooltip content={busy ? "You can organize as soon as Archivist has finished looking through your files." : ready ? `${plural(ready, "item")} ready to move into place` : "Everything is in place"}>
          <span>
            <Button variant="primary" icon={<Wand2 size={15} />} disabled={busy} onClick={() => openSheet("organize")}>
              Organize…
            </Button>
          </span>
        </Tooltip>
      </Toolbar>
      <ScanBanner />
      {(stats.data?.review ?? 0) > 0 && view.kind === "list" && view.list === "all" && !search && (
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
      <div className="browse__body">{body}</div>
    </>
  );
});

function ViewEmpty({ view, scanning }: { view: View; scanning: boolean }) {
  if (scanning) return <Loading label="Looking for files… items will appear here as they’re found." />;
  if (view.kind === "list") {
    switch (view.list) {
      case "unsorted":
        return <EmptyState icon={<CheckCircle2 size={26} />} title="Nothing unsorted">Every item has a place. Nice work.</EmptyState>;
      case "duplicates":
        return <EmptyState icon={<Copy size={26} />} title="No duplicates">When the same file shows up twice, you’ll find it here.</EmptyState>;
      case "missing":
        return <EmptyState icon={<FileQuestion size={26} />} title="No missing files">Files moved or deleted outside Archivist will show up here.</EmptyState>;
      default:
        return (
          <EmptyState
            icon={<FolderOpen size={26} />}
            title="This library is empty"
            action={<Button variant="primary" icon={<RefreshCw size={15} />} onClick={() => api.scanStart().catch(() => undefined)}>Scan for files</Button>}
          >
            Copy some files into the library folder, then scan to bring them in.
          </EmptyState>
        );
    }
  }
  return <EmptyState icon={<FolderOpen size={26} />} title="Nothing here yet">Items you organize into this folder will appear here.</EmptyState>;
}
