// Tauri backend: thin wrappers around invoke() and listen().
// Command names and payloads are documented in COMMANDS.md.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import type { Backend, MenuId } from "./backend";
import type {
  HistoryEntry,
  Item,
  ItemPage,
  LibraryInfo,
  LibrarySettings,
  LibraryStats,
  OntologyNode,
  OntologyTree,
  PlanPreview,
  PlanProgress,
  PresetInfo,
  Proposals,
  RecentLibrary,
  ScanProgress,
} from "./types";

export const tauriBackend: Backend = {
  kind: "tauri",

  coreVersion: () => invoke<string>("core_version"),
  presets: () => invoke<PresetInfo[]>("presets"),
  async pickFolder(title) {
    const dir = await open({ directory: true, title });
    return typeof dir === "string" ? dir : null;
  },

  libraryCreate: (root, name, kind) => invoke<LibraryInfo>("library_create", { root, name, kind }),
  libraryOpen: (root) => invoke<LibraryInfo>("library_open", { root }),
  libraryClose: () => invoke<void>("library_close"),
  libraryRecent: () => invoke<RecentLibrary[]>("library_recent"),
  libraryStats: () => invoke<LibraryStats>("library_stats"),

  scanStart: () => invoke<void>("scan_start"),
  scanCancel: () => invoke<void>("scan_cancel"),
  onScanProgress: (cb) => listen<ScanProgress>("scan://progress", (e) => cb(e.payload)),

  itemsQuery: (query) => invoke<ItemPage>("items_query", { query }),
  itemGet: (uid) => invoke<Item>("item_get", { uid }),

  ontologyTree: () => invoke<OntologyTree>("ontology_tree"),
  nodeCreate: (type, name, parentId) => invoke<OntologyNode>("node_create", { type, name, parentId }),
  nodeConfirm: (id) => invoke<void>("node_confirm", { id }),
  nodeRename: (id, name) => invoke<void>("node_rename", { id, name }),
  nodeMerge: (id, intoId) => invoke<void>("node_merge", { id, intoId }),
  nodeMove: (id, parentId) => invoke<void>("node_move", { id, parentId }),
  nodeReject: (id) => invoke<void>("node_reject", { id }),

  proposalsList: () => invoke<Proposals>("proposals_list"),
  proposalAccept: (ids, nodeId) => invoke<number>("proposal_accept", { ids, nodeId: nodeId ?? null }),
  proposalAcceptAll: (minConfidence) => invoke<number>("proposal_accept_all", { minConfidence: minConfidence ?? null }),
  proposalReject: (ids) => invoke<number>("proposal_reject", { ids }),

  planBuild: () => invoke<PlanPreview>("plan_build"),
  planApply: (planId, exclude) => invoke<HistoryEntry>("plan_apply", { planId, exclude: exclude ?? [] }),
  planUndo: (historyId) => invoke<void>("plan_undo", { historyId }),
  onPlanProgress: (cb) => listen<PlanProgress>("plan://progress", (e) => cb(e.payload)),
  historyList: () => invoke<HistoryEntry[]>("history_list"),

  settingsGet: () => invoke<LibrarySettings>("settings_get"),
  settingsSave: (settings) => invoke<LibraryInfo>("settings_save", { settings }),

  openPath: (path) => invoke<void>("open_path", { path }),
  revealPath: (path) => invoke<void>("reveal_path", { path }),

  async onMenu(cb) {
    const ids: MenuId[] = ["new-library", "open-library", "close-library", "rescan", "settings", "find", "toggle-inspector"];
    const offs = await Promise.all(ids.map((id) => listen(`menu://${id}`, () => cb(id))));
    return () => offs.forEach((off) => off());
  },
};
