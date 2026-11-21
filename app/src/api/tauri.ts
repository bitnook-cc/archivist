// Tauri backend: thin wrappers around invoke() and listen().
// Command names and payloads are documented in COMMANDS.md.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Backend, MenuId } from "./backend";
import type {
  BackupRef,
  FilingResult,
  OpenOutcome,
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
  pickFolder: (title) => invoke<string | null>("folder_pick", { title }),

  libraryCreate: (root, name, kind) => invoke<LibraryInfo>("library_create", { root, name, kind }),
  libraryOpen: (root, force) => invoke<OpenOutcome>("library_open", { root, force: force ?? null }),
  libraryRestoreBackup: (root, id) => invoke<OpenOutcome>("library_restore_backup", { root, id }),
  libraryClose: () => invoke<void>("library_close"),
  libraryRecent: () => invoke<RecentLibrary[]>("library_recent"),
  libraryRecentRemove: (root) => invoke<void>("library_recent_remove", { root }),
  libraryStats: () => invoke<LibraryStats>("library_stats"),

  scanStart: () => invoke<void>("scan_start"),
  scanCancel: () => invoke<void>("scan_cancel"),
  scanConfirmMissing: () => invoke<void>("scan_confirm_missing"),
  scanStatus: () => invoke<ScanProgress | null>("scan_status"),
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
  proposalAccept: (ids, nodeId, teach) => invoke<number>("proposal_accept", { ids, nodeId: nodeId ?? null, teach: teach ?? [] }),
  proposalAcceptAll: (minConfidence) => invoke<number>("proposal_accept_all", { minConfidence: minConfidence ?? null }),
  proposalReject: (ids) => invoke<number>("proposal_reject", { ids }),
  itemAssignPath: (uid, names, teach) => invoke<number | null>("item_assign_path", { uid, names, teach: teach ?? [] }),

  planBuild: () => invoke<PlanPreview>("plan_build"),
  planApply: (planId, exclude) => invoke<FilingResult>("plan_apply", { planId, exclude: exclude ?? [] }),
  planUndo: (historyId) => invoke<FilingResult>("plan_undo", { historyId }),
  planCancel: () => invoke<void>("plan_cancel"),
  onPlanProgress: (cb) => listen<PlanProgress>("plan://progress", (e) => cb(e.payload)),
  historyList: () => invoke<HistoryEntry[]>("history_list"),
  journalPending: () => invoke<HistoryEntry[]>("journal_pending"),
  journalResume: (id) => invoke<FilingResult>("journal_resume", { id }),
  journalRollback: (id) => invoke<FilingResult>("journal_rollback", { id }),

  settingsGet: () => invoke<LibrarySettings>("settings_get"),
  settingsSave: (settings) => invoke<LibraryInfo>("settings_save", { settings }),
  backupsList: () => invoke<BackupRef[]>("backups_list"),
  backupRestore: (id) => invoke<OpenOutcome>("backup_restore", { id }),

  openPath: (path) => invoke<void>("open_path", { path }),
  revealPath: (path) => invoke<void>("reveal_path", { path }),

  async onMenu(cb) {
    const ids: MenuId[] = ["new-library", "open-library", "close-library", "rescan", "settings", "find", "toggle-inspector"];
    const offs = await Promise.all(ids.map((id) => listen(`menu://${id}`, () => cb(id))));
    return () => offs.forEach((off) => off());
  },
};
