// TanStack Query hooks over the active backend.
// Every query about the open library is keyed by its root (F4), so a library opened after
// another never shows the previous one's cached counts, tree or items.
import { QueryClient, useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useUI } from "../state/store";
import { api } from "./index";
import type { ItemQuery, LibrarySettings, Lookups } from "./types";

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
  item: (root: string, uid: string) => [...libKey(root), "item", uid] as const,
  tree: (root: string) => [...libKey(root), "tree"] as const,
  proposals: (root: string) => [...libKey(root), "proposals"] as const,
  history: (root: string) => [...libKey(root), "history"] as const,
  pending: (root: string) => [...libKey(root), "pending"] as const,
  settings: (root: string) => [...libKey(root), "settings"] as const,
  backups: (root: string) => [...libKey(root), "backups"] as const,
  providers: (root: string) => [...libKey(root), "providers"] as const,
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

const PAGE = 400;
const sameView = (a: ItemQuery, b: ItemQuery) => a.list === b.list && a.nodeId === b.nodeId;

export function useItems(q: ItemQuery) {
  return useInfiniteQuery({
    queryKey: keys.items(useRoot(), q),
    queryFn: ({ pageParam }) => api.itemsQuery({ ...q, cursor: pageParam, limit: PAGE }),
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
  useLibMutation(({ ids, nodeId, teach }: { ids: number[]; nodeId?: number; teach?: string[] }) => api.proposalAccept(ids, nodeId, teach));
export const useAcceptAll = () => useLibMutation((minConfidence?: number) => api.proposalAcceptAll(minConfidence));
export const useReject = () => useLibMutation((ids: number[]) => api.proposalReject(ids));
export const useAssignPath = () =>
  useLibMutation(({ uid, names, teach }: { uid: string; names: string[]; teach?: string[] }) => api.itemAssignPath(uid, names, teach));
export const useUnplace = () => useLibMutation((uid: string) => api.itemUnplace(uid));
export const useNodeConfirm = () => useLibMutation((id: number) => api.nodeConfirm(id));
export const useNodeRename = () => useLibMutation(({ id, name }: { id: number; name: string }) => api.nodeRename(id, name));
export const useNodeMerge = () => useLibMutation(({ id, intoId }: { id: number; intoId: number }) => api.nodeMerge(id, intoId));
export const useNodeReject = () => useLibMutation((id: number) => api.nodeReject(id));
export const useNodeCreate = () =>
  useLibMutation(({ type, name, parentId }: { type: string; name: string; parentId: number | null }) =>
    api.nodeCreate(type, name, parentId),
  );
export const useUndo = () => useLibMutation((id: string) => api.planUndo(id));
export const useResume = () => useLibMutation((id: string) => api.journalResume(id));
export const useRollback = () => useLibMutation((id: string) => api.journalRollback(id));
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
