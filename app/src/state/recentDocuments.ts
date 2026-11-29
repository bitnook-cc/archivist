import { useEffect } from "react";
import { api, type ItemQuery } from "../api";
import { queryClient } from "../api/queries";
import { useReader } from "./reader";
import { useUI } from "./store";

/** Entries in File › Open Recent Document. */
const MENU_ENTRIES = 10;
/** The reader saves where it is shortly after a book opens; the lists follow a little later. */
const SETTLE_MS = 1500;

/**
 * Recently read documents: File › Open Recent Document follows the Recent list (refreshed when a tab
 * opens, closes or changes), and choosing an entry opens it in a tab. Mount once, at the root.
 */
export function useRecentDocuments() {
  const root = useUI((s) => s.library?.root);
  const tabs = useReader((s) => s.tabs.length);
  const active = useReader((s) => s.active);

  useEffect(() => {
    if (!root) {
      api.menuSetRecentDocuments([]).catch(() => undefined);
      return;
    }
    const timer = setTimeout(() => {
      api
        .itemsQuery({ list: "recent", limit: MENU_ENTRIES })
        .then((page) => api.menuSetRecentDocuments(page.items.slice(0, MENU_ENTRIES).map((i) => ({ uid: i.uid, title: i.title }))))
        .catch(() => undefined);
      void queryClient.invalidateQueries({
        predicate: (q) => q.queryKey[2] === "items" && (q.queryKey[3] as ItemQuery | undefined)?.list === "recent",
      });
    }, SETTLE_MS);
    return () => clearTimeout(timer);
  }, [root, tabs, active]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let cancelled = false;
    api
      .onOpenDocument((uid) => {
        api
          .itemGet(uid)
          .then((item) => useReader.getState().open(item))
          .catch(() => undefined);
      })
      .then((un) => (cancelled ? un() : (stop = un)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      stop?.();
    };
  }, []);
}
