import { useCallback, useEffect, useMemo, useState, type KeyboardEvent } from "react";
import type { ItemQuery, ItemSummary } from "../../api";
import { useItems } from "../../api/queries";
import { useUI, type View } from "../../state/store";

/** Debounce a fast-changing value (search typing). */
export function useDebounced<T>(value: T, ms = 180): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

export function queryForView(view: View, search: string): ItemQuery {
  const q: ItemQuery = { search: search.trim() || undefined };
  if (view.kind === "list") q.list = view.list;
  if (view.kind === "node") q.nodeId = view.id;
  return q;
}

/** Flattened, infinitely-loaded item list for the current view. */
export function useItemList() {
  const view = useUI((s) => s.view);
  const search = useDebounced(useUI((s) => s.search));
  const query = useMemo(() => queryForView(view, search), [view, search]);
  const res = useItems(query);
  const items: ItemSummary[] = useMemo(() => res.data?.pages.flatMap((p) => p.items) ?? [], [res.data]);
  const total = res.data?.pages[0]?.total ?? 0;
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

/** Arrow-key selection over a list laid out in `cols` columns. Returns a keydown handler. */
export function useListKeys(items: ItemSummary[], cols: number, scrollTo: (index: number) => void, onActivate: (item: ItemSummary) => void) {
  const selectedUid = useUI((s) => s.selectedUid);
  const select = useUI((s) => s.select);
  return useCallback(
    (e: KeyboardEvent) => {
      if (!items.length) return;
      const cur = items.findIndex((i) => i.uid === selectedUid);
      let next = cur;
      switch (e.key) {
        case "ArrowRight": next = cols > 1 ? cur + 1 : cur; break;
        case "ArrowLeft": next = cols > 1 ? cur - 1 : cur; break;
        case "ArrowDown": next = cur < 0 ? 0 : cur + cols; break;
        // In the top row, ArrowUp stays put rather than jumping to the first item (F9).
        case "ArrowUp": next = cur - cols < 0 ? cur : cur - cols; break;
        case "Home": next = 0; break;
        case "End": next = items.length - 1; break;
        case "PageDown": next = cur + cols * 5; break;
        case "PageUp": next = cur - cols * 5; break;
        case "Enter":
          if (cur >= 0) { e.preventDefault(); onActivate(items[cur]); }
          return;
        case "Escape":
          select(null);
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
    [items, cols, selectedUid, select, scrollTo, onActivate],
  );
}
