// TanStack Query hooks over the active backend.
import { QueryClient, useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "./index";
import type { ItemQuery, LibrarySettings } from "./types";

export const queryClient = new QueryClient({
  defaultOptions: {
    queries: { staleTime: 30_000, retry: false, refetchOnWindowFocus: false },
  },
});

export const keys = {
  presets: ["presets"] as const,
  version: ["version"] as const,
  recent: ["recent"] as const,
  stats: ["lib", "stats"] as const,
  items: (q: ItemQuery) => ["lib", "items", q] as const,
  item: (uid: string) => ["lib", "item", uid] as const,
  tree: ["lib", "tree"] as const,
  proposals: ["lib", "proposals"] as const,
  history: ["lib", "history"] as const,
  settings: ["lib", "settings"] as const,
};

/** Refresh everything that belongs to the open library. */
export function invalidateLibrary(qc = queryClient) {
  return qc.invalidateQueries({ queryKey: ["lib"] });
}

export const usePresets = () => useQuery({ queryKey: keys.presets, queryFn: api.presets, staleTime: Infinity });
export const useVersion = () => useQuery({ queryKey: keys.version, queryFn: api.coreVersion, staleTime: Infinity });
export const useRecent = () => useQuery({ queryKey: keys.recent, queryFn: api.libraryRecent });
export const useStats = () => useQuery({ queryKey: keys.stats, queryFn: api.libraryStats });
export const useTree = () => useQuery({ queryKey: keys.tree, queryFn: api.ontologyTree });
export const useProposals = () => useQuery({ queryKey: keys.proposals, queryFn: api.proposalsList });
export const useHistory = () => useQuery({ queryKey: keys.history, queryFn: api.historyList });
export const useSettings = (enabled = true) =>
  useQuery({ queryKey: keys.settings, queryFn: api.settingsGet, enabled });

export const useItem = (uid: string | null) =>
  useQuery({ queryKey: keys.item(uid ?? ""), queryFn: () => api.itemGet(uid!), enabled: !!uid });

const PAGE = 400;
export function useItems(q: ItemQuery) {
  return useInfiniteQuery({
    queryKey: keys.items(q),
    queryFn: ({ pageParam }) => api.itemsQuery({ ...q, cursor: pageParam, limit: PAGE }),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.nextCursor,
    placeholderData: (prev) => prev,
  });
}

function useLibMutation<A, R>(fn: (a: A) => Promise<R>) {
  const qc = useQueryClient();
  return useMutation({ mutationFn: fn, onSuccess: () => invalidateLibrary(qc) });
}

export const useAccept = () =>
  useLibMutation(({ ids, nodeId }: { ids: number[]; nodeId?: number }) => api.proposalAccept(ids, nodeId));
export const useAcceptAll = () => useLibMutation((minConfidence?: number) => api.proposalAcceptAll(minConfidence));
export const useReject = () => useLibMutation((ids: number[]) => api.proposalReject(ids));
export const useNodeConfirm = () => useLibMutation((id: number) => api.nodeConfirm(id));
export const useNodeRename = () => useLibMutation(({ id, name }: { id: number; name: string }) => api.nodeRename(id, name));
export const useNodeMerge = () => useLibMutation(({ id, intoId }: { id: number; intoId: number }) => api.nodeMerge(id, intoId));
export const useNodeReject = () => useLibMutation((id: number) => api.nodeReject(id));
export const useNodeCreate = () =>
  useLibMutation(({ type, name, parentId }: { type: string; name: string; parentId: number | null }) =>
    api.nodeCreate(type, name, parentId),
  );
export const useUndo = () => useLibMutation((id: string) => api.planUndo(id));
export const useSaveSettings = () => useLibMutation((s: LibrarySettings) => api.settingsSave(s));
