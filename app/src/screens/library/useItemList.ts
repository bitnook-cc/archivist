import { useCallback, useEffect, useMemo, useState, type KeyboardEvent, type MouseEvent } from "react";
import type { ItemQuery, ItemSummary } from "../../api";
import { useItems, useStats } from "../../api/queries";
import { factsOf } from "../../lib/format";
import { useUI, type ActiveFilter, type SearchScope, type Sort, type View } from "../../state/store";

/** Debounce a fast-changing value (search typing). */
export function useDebounced<T>(value: T, ms = 180): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

export function queryForView(view: View, search: string, filters: ActiveFilter[] = [], hideTypes: string[] = [], sort?: Sort): ItemQuery {
  const q: ItemQuery = { search: search.trim() || undefined };
  // Hidden types (maps, tokens) stay out unless asked for by a Type filter.
  if (hideTypes.length && !filters.some((f) => f.facet === "type")) q.hideTypes = hideTypes;
  if (view.kind === "list") q.list = view.list;
  if (view.kind === "node") q.place = view.path;
  if (view.kind === "folder") q.folder = view.path;
  if (view.kind === "history" || view.kind === "shows") q.list = "all";
  if (view.kind === "show") q.show = view.key;
  // A show lists its episodes in order, Recent the latest first.
  if (sort && view.kind !== "show" && !(view.kind === "list" && view.list === "recent") && (sort.by !== "title" || sort.reverse)) {
    q.sort = sort.by;
    if (sort.reverse) q.reverse = true;
  }
  if (filters.length) q.tags = filters.map((f) => f.key);
  return q;
}

/** Titles or "Inside files"; a library without PDFs and eBooks has only titles to search. */
export function useSearchScope(): SearchScope {
  const scope = useUI((s) => s.searchScope);
  const stats = useStats();
  return stats.data?.searchable === 0 ? "titles" : scope;
}

/** The query of the current view, search and tag filters (debounced search). */
export function useViewQuery(): ItemQuery {
  const view = useUI((s) => s.view);
  const filters = useUI((s) => s.filters);
  const scope = useSearchScope();
  // Searching inside the files leaves the list (and the "Browse by" counts) unfiltered by title.
  const search = useDebounced(useUI((s) => (scope === "inside" ? "" : s.search)));
  const sort = useUI((s) => s.sort);
  const hidden = useUI((s) => s.library?.hiddenTypes);
  const showHidden = useUI((s) => s.showHiddenTypes);
  const hideTypes = useMemo(() => (showHidden ? [] : (hidden ?? [])), [showHidden, hidden]);
  return useMemo(() => queryForView(view, search, filters, hideTypes, sort), [view, search, filters, hideTypes, sort]);
}

/** The TV start page is showing its shows (and not what a search or a filter found). */
export function useOnShows(): boolean {
  const scope = useSearchScope();
  return useUI((s) => s.view.kind === "shows" && !s.filters.length && (scope === "inside" || !s.search.trim()));
}

/** Flattened, infinitely-loaded item list for the current view. */
export function useItemList() {
  const query = useViewQuery();
  // The start page of a TV library shows its shows; the items only when searched or filtered.
  const res = useItems(query, !useOnShows());
  const season = useUI((s) => (s.view.kind === "show" ? s.view.season : undefined));
  const items: ItemSummary[] = useMemo(() => {
    const all = res.data?.pages.flatMap((p) => p.items) ?? [];
    // A show comes in one page: one season of it is picked here.
    return season == null ? all : all.filter((i) => (factsOf(i).season ?? "") === season);
  }, [res.data, season]);
  const total = season == null ? (res.data?.pages[0]?.total ?? 0) : items.length;
  const { hasNextPage, isFetchingNextPage, fetchNextPage } = res;
  const loadMoreNear = useCallback(
    (index: number) => {
      if (hasNextPage && !isFetchingNextPage && index >= items.length - 60) fetchNextPage();
    },
    [hasNextPage, isFetchingNextPage, fetchNextPage, items.length],
  );
  return {
    items,
    total,
    query,
    isLoading: res.isLoading,
    isError: res.isError,
    error: res.error,
    isFetching: res.isFetching,
    loadMoreNear,
    refetch: res.refetch,
  };
}

/**
 * Clicking an item: select it; Ctrl/⌘-click adds it to (or takes it out of) the selection; Shift-click
 * selects the range from the last clicked one.
 */
export function usePick(items: ItemSummary[]) {
  return useCallback(
    (uid: string, e: MouseEvent) => {
      const s = useUI.getState();
      if (e.shiftKey) {
        e.preventDefault(); // no text selection
        s.pickRange(
          uid,
          items.map((i) => i.uid),
        );
      } else if (e.metaKey || e.ctrlKey) s.pickToggle(uid);
      else s.select(uid);
    },
    [items],
  );
}

/** Whether `uid` is selected (alone, or as part of several). */
export function useIsSelected() {
  const selectedUid = useUI((s) => s.selectedUid);
  const selection = useUI((s) => s.selection);
  const set = useMemo(() => new Set(selection), [selection]);
  return useCallback((uid: string) => (set.size ? set.has(uid) : uid === selectedUid), [set, selectedUid]);
}

/** Item rows of a grid as [start, end): each group starts a new row. */
export function gridRows(count: number, cols: number, starts: number[] = [0]): [number, number][] {
  const out: [number, number][] = [];
  starts.forEach((from, g) => {
    const to = starts[g + 1] ?? count;
    for (let i = from; i < to; i += cols) out.push([i, Math.min(i + cols, to)]);
  });
  return out;
}

/** The item `by` rows up or down from `cur`, in the same column; past the last row, the last item. */
export function moveRow(rows: [number, number][], cur: number, by: number): number {
  const at = rows.findIndex(([a, b]) => cur >= a && cur < b);
  if (at < 0) return 0;
  const to = at + by;
  if (to < 0) return by === -1 ? cur : 0;
  if (to >= rows.length) return rows[rows.length - 1][1] - 1;
  return Math.min(rows[to][0] + cur - rows[at][0], rows[to][1] - 1);
}

/** Arrow-key selection over a list laid out in `cols` columns (`starts`: where its groups begin). Returns a keydown handler. */
export function useListKeys(items: ItemSummary[], cols: number, scrollTo: (index: number) => void, onActivate: (item: ItemSummary) => void, starts?: number[]) {
  const selectedUid = useUI((s) => s.selectedUid);
  const select = useUI((s) => s.select);
  return useCallback(
    (e: KeyboardEvent) => {
      if (!items.length) return;
      const cur = items.findIndex((i) => i.uid === selectedUid);
      let next = cur;
      const rows = () => gridRows(items.length, cols, starts);
      switch (e.key) {
        case "ArrowRight": next = cols > 1 ? cur + 1 : cur; break;
        case "ArrowLeft": next = cols > 1 ? cur - 1 : cur; break;
        case "ArrowDown": next = moveRow(rows(), cur, 1); break;
        // In the top row, ArrowUp stays put rather than jumping to the first item (F9).
        case "ArrowUp": next = cur < 0 ? cur : moveRow(rows(), cur, -1); break;
        case "Home": next = 0; break;
        case "End": next = items.length - 1; break;
        case "PageDown": next = moveRow(rows(), cur, 5); break;
        case "PageUp": next = moveRow(rows(), cur, -5); break;
        case "Enter":
          if (cur >= 0) { e.preventDefault(); onActivate(items[cur]); }
          return;
        case "Escape":
          select(null);
          return;
        case "a":
        case "A":
          // Ctrl/⌘+A: everything listed so far (a series, a search…), e.g. to download it all.
          if (e.metaKey || e.ctrlKey) {
            e.preventDefault();
            useUI.getState().selectAll(items.map((i) => i.uid));
          }
          return;
        default:
          return;
      }
      e.preventDefault();
      next = Math.max(0, Math.min(items.length - 1, next));
      if (next !== cur || cur < 0) {
        select(items[next].uid);
        scrollTo(next);
      }
    },
    [items, cols, starts, selectedUid, select, scrollTo, onActivate],
  );
}
