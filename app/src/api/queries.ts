// TanStack Query hooks over the active backend.
// Every query about the open library is keyed by its root (F4), so a library opened after
// another never shows the previous one's cached counts, tree or items.
import { QueryClient, useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { adoptingIfNeeded } from "../state/adopt";
import { useUI } from "../state/store";
import { api } from "./index";
import type { FolderTag, ItemQuery, LibrarySettings, Lookups } from "./types";

export const queryClient = new QueryClient({
  defaultOptions: {
    queries: { staleTime: 30_000, retry: false, refetchOnWindowFocus: false },
  },
});

export const libKey = (root: string) => ["lib", root] as const;

export const keys = {
  presets: ["presets"] as const,
  version: ["version"] as const,
  recent: ["recent"] as const,
  stats: (root: string) => [...libKey(root), "stats"] as const,
  items: (root: string, q: ItemQuery) => [...libKey(root), "items", q] as const,
  shows: (root: string) => [...libKey(root), "shows"] as const,
  item: (root: string, uid: string) => [...libKey(root), "item", uid] as const,
  tree: (root: string) => [...libKey(root), "tree"] as const,
  proposals: (root: string) => [...libKey(root), "proposals"] as const,
  history: (root: string) => [...libKey(root), "history"] as const,
  pending: (root: string) => [...libKey(root), "pending"] as const,
  settings: (root: string) => [...libKey(root), "settings"] as const,
  backups: (root: string) => [...libKey(root), "backups"] as const,
  providers: (root: string) => [...libKey(root), "providers"] as const,
  facets: (root: string) => [...libKey(root), "facets"] as const,
  facetCounts: (root: string, q: ItemQuery, facet?: string, limit?: number) => [...libKey(root), "facetCounts", q, facet ?? null, limit ?? null] as const,
  tagValues: (root: string, facet: string, search: string) => [...libKey(root), "tagValues", facet, search] as const,
  tagSources: (root: string) => [...libKey(root), "tagSources"] as const,
  folders: (root: string) => [...libKey(root), "folders"] as const,
  libraryFolders: (root: string) => [...libKey(root), "libraryFolders"] as const,
  selectionTags: (root: string, uids: string[]) => [...libKey(root), "selectionTags", uids] as const,
  subfolderTags: (root: string, folder: string, facet: string) => [...libKey(root), "subfolderTags", folder, facet] as const,
  tagRules: (root: string) => [...libKey(root), "tagRules"] as const,
};

/** Refresh everything that belongs to the open library. */
export function invalidateLibrary(qc = queryClient) {
  return qc.invalidateQueries({ queryKey: ["lib"] });
}

/** Drop everything cached for a library (it was closed or another one was opened). */
export function forgetLibrary(root: string, qc = queryClient) {
  qc.removeQueries({ queryKey: libKey(root) });
}

// When the open library changes, the previous one's cache goes.
useUI.subscribe((s, prev) => {
  const was = prev.library?.root;
  if (was && was !== s.library?.root) forgetLibrary(was);
});

const useRoot = () => useUI((s) => s.library?.root ?? "");

export const usePresets = () => useQuery({ queryKey: keys.presets, queryFn: () => api.presets(), staleTime: Infinity });
export const useVersion = () => useQuery({ queryKey: keys.version, queryFn: () => api.coreVersion(), staleTime: Infinity });
export const useRecent = () => useQuery({ queryKey: keys.recent, queryFn: () => api.libraryRecent() });
export const useStats = () => useQuery({ queryKey: keys.stats(useRoot()), queryFn: () => api.libraryStats() });
export const useTree = () => useQuery({ queryKey: keys.tree(useRoot()), queryFn: () => api.ontologyTree() });
export const useProposals = () => useQuery({ queryKey: keys.proposals(useRoot()), queryFn: () => api.proposalsList() });
export const useHistory = () => useQuery({ queryKey: keys.history(useRoot()), queryFn: () => api.historyList() });
export const usePendingJournals = () => useQuery({ queryKey: keys.pending(useRoot()), queryFn: () => api.journalPending() });
export function useBackups(enabled = true) {
  return useQuery({ queryKey: keys.backups(useRoot()), queryFn: () => api.backupsList(), enabled });
}
export function useSettings(enabled = true) {
  return useQuery({ queryKey: keys.settings(useRoot()), queryFn: () => api.settingsGet(), enabled });
}

export function useItem(uid: string | null) {
  return useQuery({ queryKey: keys.item(useRoot(), uid ?? ""), queryFn: () => api.itemGet(uid!), enabled: !!uid });
}

/** Tag groups (all, also empty ones). */
export const useFacets = () => useQuery({ queryKey: keys.facets(useRoot()), queryFn: () => api.facetsList() });

/** "Browse by" counts for the items `q` lists. */
export function useFacetCounts(q: ItemQuery, facet?: string, limit?: number, enabled = true) {
  return useQuery({
    queryKey: keys.facetCounts(useRoot(), q, facet, limit),
    queryFn: () => api.facetCounts(q, facet, limit),
    enabled,
    // Keep the previous counts while filters change: the sidebar shouldn't flicker.
    placeholderData: (prev) => prev,
  });
}

export function useTagValues(facet: string | null, search: string, limit = 8) {
  return useQuery({
    queryKey: keys.tagValues(useRoot(), facet ?? "", search),
    queryFn: () => api.tagValues(facet!, search || undefined, limit),
    enabled: !!facet,
    placeholderData: (prev) => prev,
  });
}

export function useTagSources(enabled = true) {
  return useQuery({ queryKey: keys.tagSources(useRoot()), queryFn: () => api.tagSourceCounts(), enabled });
}

/** The library's additional folders. */
export function useLibraryFolders(enabled = true) {
  return useQuery({ queryKey: keys.libraryFolders(useRoot()), queryFn: () => api.libraryFolders(), enabled });
}

/** The library's folders on disk. */
export function useFolders(enabled = true) {
  return useQuery({ queryKey: keys.folders(useRoot()), queryFn: () => api.foldersList(), enabled });
}

export function useSelectionTags(uids: string[], enabled = true) {
  return useQuery({ queryKey: keys.selectionTags(useRoot(), uids), queryFn: () => api.selectionTags(uids), enabled: enabled && uids.length > 0 });
}

export function useSubfolderTags(folder: string | null, facet: string | null) {
  return useQuery({
    queryKey: keys.subfolderTags(useRoot(), folder ?? "", facet ?? ""),
    queryFn: () => api.subfolderTags(folder!, facet!),
    enabled: folder != null && !!facet,
    // A new review starts from what the folders say now.
    staleTime: 0,
  });
}

export function useTagRules(enabled = true) {
  return useQuery({ queryKey: keys.tagRules(useRoot()), queryFn: () => api.tagRulesList(), enabled });
}

const PAGE = 400;
const samePlace = (a?: number[], b?: number[]) => (a ?? []).join("/") === (b ?? []).join("/");
const sameView = (a: ItemQuery, b: ItemQuery) => a.list === b.list && samePlace(a.place, b.place) && a.folder === b.folder && a.show === b.show;

/** The shows of a TV library. */
export const useShows = (enabled = true) => useQuery({ queryKey: keys.shows(useRoot()), queryFn: () => api.showsList(), enabled });

export function useItems(q: ItemQuery, enabled = true) {
  return useInfiniteQuery({
    queryKey: keys.items(useRoot(), q),
    queryFn: ({ pageParam }) => api.itemsQuery({ ...q, cursor: pageParam, limit: PAGE }),
    enabled,
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.nextCursor,
    // Keep the old rows only while refining a search in the same view (F7); a new view
    // starts empty instead of showing the previous rows under the new title.
    placeholderData: (prev, prevQuery) => {
      const prevQ = prevQuery?.queryKey[3] as ItemQuery | undefined;
      return prevQ && sameView(prevQ, q) ? prev : undefined;
    },
  });
}

/** Mutations refresh the library whether they worked or not: a failed change may still have done part of its work. */
function useLibMutation<A, R>(fn: (a: A) => Promise<R>) {
  const qc = useQueryClient();
  return useMutation({ mutationFn: fn, onSettled: () => invalidateLibrary(qc) });
}

export const useAccept = () =>
  useLibMutation(({ ids, place, teach }: { ids: number[]; place?: number[]; teach?: string[] }) => api.proposalAccept(ids, place, teach));
export const useAcceptAll = () => useLibMutation((minConfidence?: number) => api.proposalAcceptAll(minConfidence));
export const useReject = () => useLibMutation((ids: number[]) => api.proposalReject(ids));
export const useAssignPath = () =>
  useLibMutation(({ uid, names, teach }: { uid: string; names: string[]; teach?: string[] }) => api.itemAssignPath(uid, names, teach));
export const useUnplace = () => useLibMutation((uids: string[]) => api.itemsUnplace(uids));
export const useAttachmentDecide = () => useLibMutation(({ hash, keep }: { hash: string; keep: boolean }) => api.attachmentDecide(hash, keep));
export const useNodeConfirm = () => useLibMutation((id: number) => api.nodeConfirm(id));
export const useNodeRename = () => useLibMutation(({ id, name }: { id: number; name: string }) => api.nodeRename(id, name));
export const useNodeMerge = () => useLibMutation(({ id, intoId }: { id: number; intoId: number }) => api.nodeMerge(id, intoId));
export const useNodeReject = () => useLibMutation((id: number) => api.nodeReject(id));
export const useNodeCreate = () =>
  useLibMutation(({ type, name }: { type: string; name: string }) => api.nodeCreate(type, name));
export const useUndo = () => useLibMutation((id: string) => api.planUndo(id));
// A run another computer started is finished here only after the user said so (state/adopt.ts).
export const useResume = () => useLibMutation((id: string) => adoptingIfNeeded(id, () => api.journalResume(id)));
export const useRollback = () => useLibMutation((id: string) => adoptingIfNeeded(id, () => api.journalRollback(id)));
export const useJournalStrays = () => {
  const root = useRoot();
  return useQuery({ queryKey: [...libKey(root), "journalStrays"], queryFn: () => api.journalStrays(), enabled: !!root });
};
export const useItemTagAdd = () => useLibMutation(({ uid, facet, name }: { uid: string; facet: string; name: string }) => api.itemTagAdd(uid, facet, name));
export const useItemTagRemove = () => useLibMutation(({ uid, id }: { uid: string; id: number }) => api.itemTagRemove(uid, id));
export const useItemsTagAdd = () =>
  useLibMutation(({ uids, facet, name }: { uids: string[]; facet: string; name: string }) => api.itemsTagAdd(uids, facet, name));
export const useItemsTagRemove = () => useLibMutation(({ uids, id }: { uids: string[]; id: number }) => api.itemsTagRemove(uids, id));
export const useFoldersTag = () =>
  useLibMutation(({ facet, folders, keep }: { facet: string; folders: FolderTag[]; keep: boolean }) => api.foldersTag(facet, folders, keep));
export const useTagRuleRemove = () => useLibMutation(({ id, keepTags }: { id: number; keepTags: boolean }) => api.tagRuleRemove(id, keepTags));
export const useFacetAdd = () => useLibMutation((label: string) => api.facetAdd(label));
export const useFacetRename = () => useLibMutation(({ id, label }: { id: string; label: string }) => api.facetRename(id, label));
export const useFacetRemove = () => useLibMutation((id: string) => api.facetRemove(id));
export const useTagsRemoveSource = () => useLibMutation((source: string) => api.tagsRemoveSource(source));
export const useSaveSettings = () => useLibMutation((s: LibrarySettings) => api.settingsSave(s));

/** Look-ups (tag providers) with this computer's permission. */
export function useProviders(enabled = true) {
  return useQuery({ queryKey: keys.providers(useRoot()), queryFn: () => api.providersList(), enabled });
}

/** A change to the look-ups: the answer is the new list. */
export function useLookupChange<A>(fn: (a: A) => Promise<Lookups>) {
  const qc = useQueryClient();
  const root = useRoot();
  return useMutation({
    mutationFn: fn,
    onSuccess: (list) => qc.setQueryData(keys.providers(root), list),
    onError: () => qc.invalidateQueries({ queryKey: keys.providers(root) }),
  });
}

/**
 * Run a mutation's outcome callbacks from its promise (`mutateAsync`), not per-call `mutate`
 * options: those never fire once the component that called them unmounted, so a failed undo
 * would say nothing if the user switched view meanwhile (F15).
 */
export function settle<T>(p: Promise<T>, on: { onSuccess?: (data: T) => void; onError?: (e: unknown) => void; onSettled?: () => void }): void {
  p.then(
    (data) => on.onSuccess?.(data),
    (e) => on.onError?.(e),
  ).finally(() => on.onSettled?.());
}
