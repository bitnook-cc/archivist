// Tauri backend: thin wrappers around invoke() and listen().
// Command names and payloads are documented in COMMANDS.md.
import { convertFileSrc, invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { currentSession } from "./session";
import type { Backend, MenuId } from "./backend";
import { epubLoader, type EpubEntry } from "./epub";
import type {
  BackupRef,
  BackupRestored,
  TakenOver,
  CloudPlan,
  CloudProgress,
  Facet,
  FacetCounts,
  AssistantImported,
  AssistantStatus,
  ClientConnected,
  McpClient,
  FilingResult,
  ForgetReport,
  IndexDeleted,
  IndexEntry,
  IndexList,
  IndexOverview,
  IndexProgress,
  OpenOutcome,
  HistoryEntry,
  Item,
  ItemPage,
  ItemTag,
  LibraryDeleted,
  LeftoverPreview,
  Leftovers,
  LeftoversReport,
  LibraryInfo,
  LibrarySettings,
  LibraryStats,
  OntologyNode,
  OntologyTree,
  PlanPreview,
  PlanProgress,
  PresetInfo,
  Proposals,
  OutlineItem,
  PageFind,
  FindPages,
  ReaderBook,
  ReaderContent,
  InsideResults,
  ReadingStatus,
  Show,
  FolderGuess,
  RecentLibrary,
  ScanProgress,
  AiModel,
  Lookups,
  LookupProgress,
  TagValue,
  BulkTagReport,
  FolderInfo,
  LibraryFolder,
  SelectionTag,
  SubfolderTag,
  TagRule,
  ThumbReady,
  UpdateInfo,
} from "./types";
import type { Update } from "@tauri-apps/plugin-updater";

/** The reader's page scheme (`reader.rs` in the shell). */
const PAGE_SCHEME = "archivist-page";

/** Cover thumbnails come on their own scheme (`thumbs.rs`): only the open library's, always as images (S14). */
const THUMB_SCHEME = "archivist-thumb";

/** The core sends cover thumbnails as file paths; the webview loads them through the cover scheme. */
const url = (path: string | null) => (path ? convertFileSrc(path, THUMB_SCHEME) : null);
function withCovers<T extends { thumb: string | null; thumbLarge: string | null }>(it: T): T {
  return { ...it, thumb: url(it.thumb), thumbLarge: url(it.thumbLarge) };
}

/**
 * Every call names the library opening on screen (S13): the shell refuses a change meant for a
 * library that was replaced meanwhile. Commands that don't take it ignore it.
 */
function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const session = currentSession();
  return tauriInvoke<T>(cmd, session == null ? args : { ...args, session });
}

/** The update found by the last check, until it is installed. */
let pendingUpdate: Update | null = null;

export const tauriBackend: Backend = {
  kind: "tauri",

  coreVersion: () => invoke<string>("core_version"),
  presets: () => invoke<PresetInfo[]>("presets"),
  pickFolder: (title) => invoke<string | null>("folder_pick", { title }),
  folderGuess: (root) => invoke<FolderGuess>("folder_guess", { root }),

  libraryCreate: (root, name, kind, organize) => invoke<LibraryInfo>("library_create", { root, name, kind, organize: organize ?? false }),
  libraryOpen: (root, force) => invoke<OpenOutcome>("library_open", { root, force: force ?? null }),
  libraryRestoreBackup: (root, id, force) => invoke<OpenOutcome>("library_restore_backup", { root, id, force: force ?? null }),
  libraryNewCatalog: (root, force) => invoke<OpenOutcome>("library_new_catalog", { root, force: force ?? null }),
  onFilesChanged: (cb) => listen<{ session: number }>("library://files-changed", (e) => cb(e.payload)),
  onTakenOver: (cb) => listen<TakenOver>("library://taken-over", (e) => cb(e.payload)),
  libraryClose: () => invoke<void>("library_close"),
  libraryDelete: () => invoke<LibraryDeleted>("library_delete"),
  libraryRecent: () => invoke<RecentLibrary[]>("library_recent"),
  libraryRecentRemove: (root) => invoke<void>("library_recent_remove", { root }),
  libraryStats: () => invoke<LibraryStats>("library_stats"),

  scanStart: (auto) => invoke<void>("scan_start", { auto: auto ?? null }),
  scanCancel: () => invoke<void>("scan_cancel"),
  scanConfirmMissing: () => invoke<void>("scan_confirm_missing"),
  scanStatus: () => invoke<ScanProgress | null>("scan_status"),
  onScanProgress: (cb) => listen<ScanProgress>("scan://progress", (e) => cb(e.payload)),


  showsList: async () => (await invoke<Show[]>("shows_list")).map((s) => ({ ...s, thumb: url(s.thumb), nextThumb: url(s.nextThumb) })),
  itemsQuery: async (query) => {
    const page = await invoke<ItemPage>("items_query", { query });
    return { ...page, items: page.items.map(withCovers) };
  },
  itemGet: async (uid) => withCovers(await invoke<Item>("item_get", { uid })),
  onThumbsReady: (cb) =>
    listen<{ items: ThumbReady[] }>("thumbs://ready", (e) =>
      cb(e.payload.items.map((t) => ({ uid: t.uid, thumb: convertFileSrc(t.thumb, THUMB_SCHEME), thumbLarge: url(t.thumbLarge) }))),
    ),

  ontologyTree: () => invoke<OntologyTree>("ontology_tree"),
  nodeCreate: (type, name) => invoke<OntologyNode>("node_create", { type, name }),
  nodeConfirm: (id) => invoke<void>("node_confirm", { id }),
  nodeRename: (id, name) => invoke<void>("node_rename", { id, name }),
  nodeMerge: (id, intoId) => invoke<void>("node_merge", { id, intoId }),
  nodeReject: (id) => invoke<void>("node_reject", { id }),

  proposalsList: async () => {
    const p = await invoke<Proposals>("proposals_list");
    return { ...p, items: p.items.map((x) => ({ ...x, item: withCovers(x.item) })) };
  },
  proposalAccept: (ids, place, teach) => invoke<number>("proposal_accept", { ids, place: place ?? null, teach: teach ?? [] }),
  proposalAcceptAll: (minConfidence) => invoke<number>("proposal_accept_all", { minConfidence: minConfidence ?? null }),
  proposalReject: (ids) => invoke<number>("proposal_reject", { ids }),
  itemAssignPath: (uid, names, teach) => invoke<number[]>("item_assign_path", { uid, names, teach: teach ?? [] }),
  itemsUnplace: (uids) => invoke<void>("items_unplace", { uids }),
  itemsForgetMissing: (uids) => invoke<ForgetReport>("items_forget_missing", { uids: uids ?? null }),
  assistantStatus: () => invoke<AssistantStatus>("assistant_status"),
  assistantAllow: (allow) => invoke<AssistantStatus>("assistant_allow", { allow }),
  assistantClients: () => invoke<McpClient[]>("assistant_clients"),
  assistantConnect: (client) => invoke<ClientConnected>("assistant_connect", { client }),
  assistantReset: () => invoke<number>("assistant_reset"),
  onAssistantImported: (cb) => listen<AssistantImported>("assistant://imported", (e) => cb(e.payload)),
  onSuggested: (cb) => listen<{ session: number }>("library://suggested", (e) => cb(e.payload)),
  attachmentDecide: (hash, keep) => invoke<string>("attachment_decide", { hash, keep }),

  facetsList: () => invoke<Facet[]>("facets_list"),
  facetAdd: (label) => invoke<Facet>("facet_add", { label }),
  facetRename: (id, label) => invoke<void>("facet_rename", { id, label }),
  facetRemove: (id) => invoke<number>("facet_remove", { id }),
  facetCounts: (query, facet, limit) => invoke<FacetCounts[]>("facet_counts", { query, facet: facet ?? null, limit: limit ?? null }),
  tagValues: (facet, search, limit) => invoke<TagValue[]>("tag_values", { facet, search: search ?? null, limit: limit ?? null }),
  itemTagAdd: (uid, facet, name) => invoke<ItemTag>("item_tag_add", { uid, facet, name }),
  itemTagRemove: (uid, id) => invoke<void>("item_tag_remove", { uid, id }),
  tagsRemoveSource: (source) => invoke<number>("tags_remove_source", { source }),
  tagSourceCounts: () => invoke<Record<string, number>>("tag_source_counts"),
  libraryFolders: () => invoke<LibraryFolder[]>("library_folders"),
  libraryFolderAdd: (path) => invoke<string>("library_folder_add", { path }),
  libraryFolderLocate: (name, path) => invoke<void>("library_folder_locate", { name, path }),
  libraryFolderRemove: (name) => invoke<ForgetReport>("library_folder_remove", { name }),
  foldersList: () => invoke<FolderInfo[]>("folders_list"),
  openFolder: (path) => invoke<void>("open_folder", { path }),
  selectionTags: (uids) => invoke<SelectionTag[]>("selection_tags", { uids }),
  itemsTagAdd: (uids, facet, name) => invoke<{ tag: ItemTag; report: BulkTagReport }>("items_tag_add", { uids, facet, name }),
  itemsTagRemove: (uids, id) => invoke<number>("items_tag_remove", { uids, id }),
  subfolderTags: (folder, facet) => invoke<SubfolderTag[]>("subfolder_tags", { folder, facet }),
  foldersTag: (facet, folders, keep) => invoke<BulkTagReport>("folders_tag", { facet, folders, keep }),
  tagRulesList: () => invoke<TagRule[]>("tag_rules_list"),
  tagRuleRemove: (id, keepTags) => invoke<number>("tag_rule_remove", { id, keepTags }),

  planBuild: () => invoke<PlanPreview>("plan_build"),
  planApply: (planId, exclude) => invoke<FilingResult>("plan_apply", { planId, exclude: exclude ?? [] }),
  planUndo: (historyId) => invoke<FilingResult>("plan_undo", { historyId }),
  planCancel: () => invoke<void>("plan_cancel"),
  onPlanProgress: (cb) => listen<PlanProgress>("plan://progress", (e) => cb(e.payload)),
  historyList: () => invoke<HistoryEntry[]>("history_list"),
  journalPending: () => invoke<HistoryEntry[]>("journal_pending"),
  journalResume: (id) => invoke<FilingResult>("journal_resume", { id }),
  journalRollback: (id) => invoke<FilingResult>("journal_rollback", { id }),
  journalAdopt: (id) => invoke<void>("journal_adopt", { id }),
  journalStrays: () => invoke<string[]>("journal_strays"),
  leftoversFind: () => invoke<Leftovers>("leftovers_find"),
  leftoversClean: (folders, files) => invoke<LeftoversReport>("leftovers_clean", { folders, files }),
  onLeftoversProgress: (cb) => listen<{ done: number; total: number }>("leftovers://progress", (e) => cb(e.payload)),
  leftoversPreview: (path) => invoke<LeftoverPreview>("leftovers_preview", { path }),

  settingsGet: () => invoke<LibrarySettings>("settings_get"),
  settingsSave: (settings) => invoke<LibraryInfo>("settings_save", { settings }),
  backupsList: () => invoke<BackupRef[]>("backups_list"),
  backupRestore: (id) => invoke<BackupRestored>("backup_restore", { id }),

  providersList: () => invoke<Lookups>("providers_list"),
  providerAllow: (id, configHash) => invoke<Lookups>("provider_allow", { id, configHash }),
  providerRevoke: (id) => invoke<Lookups>("provider_revoke", { id }),
  providerSetKey: (id, keyFor, key) => invoke<Lookups>("provider_set_key", { id, keyFor, key }),
  providerClearKey: (id, keyFor) => invoke<Lookups>("provider_clear_key", { id, keyFor }),
  providerSetLogin: (id, keyFor, user, password) => invoke<Lookups>("provider_set_login", { id, keyFor, user, password }),
  openServicePage: (page) => invoke<void>("open_service_page", { page }),
  providerModels: (service, key) => invoke<AiModel[]>("provider_models", { service, key }),
  providerAdd: (draft) => invoke<{ id: string; list: Lookups }>("provider_add", { draft }),
  providerRemove: (id) => invoke<Lookups>("provider_remove", { id }),
  providersSetAuto: (auto) => invoke<Lookups>("providers_set_auto", { auto }),
  providersRun: (scope) => invoke<void>("providers_run", { scope }),
  providersCancel: () => invoke<void>("providers_cancel"),
  providersStatus: () => invoke<LookupProgress | null>("providers_status"),
  onProvidersProgress: (cb) => listen<LookupProgress>("providers://progress", (e) => cb(e.payload)),

  async updateCheck(): Promise<UpdateInfo | null> {
    // Dev builds (no update key configured) never check.
    if (!(await invoke<boolean>("updater_enabled"))) return null;
    const { check } = await import("@tauri-apps/plugin-updater");
    pendingUpdate = await check();
    return pendingUpdate ? { version: pendingUpdate.version, notes: pendingUpdate.body ?? null } : null;
  },
  async updateDownload() {
    if (!pendingUpdate) throw new Error("There is no update to download.");
    await pendingUpdate.download();
  },
  async updateRestart() {
    if (!pendingUpdate) throw new Error("There is no update to install.");
    // On Windows the installer ends Archivist straight away and restarts it itself: stop the
    // scan and look-ups and let go of the library first (S18).
    await invoke<void>("app_prepare_update");
    try {
      await pendingUpdate.install();
    } catch (e) {
      throw new Error(`The update couldn’t be installed (${String(e).replace(/^Error: /, "")}). Please restart Archivist to keep working.`);
    }
    await invoke<void>("app_restart");
  },

  openPath: (path) => invoke<void>("open_path", { path }),
  revealPath: (path) => invoke<void>("reveal_path", { path }),

  cloudPlan: (action, scope) => invoke<CloudPlan>("cloud_plan", { action, scope }),
  cloudStart: (action, scope) => invoke<void>("cloud_start", { action, scope }),
  cloudCancel: () => invoke<void>("cloud_cancel"),
  cloudStatus: () => invoke<CloudProgress | null>("cloud_status"),
  onCloudProgress: (cb) => listen<CloudProgress>("cloud://progress", (e) => cb(e.payload)),

  readerOpen: (uid) => invoke<ReaderBook>("reader_open", { uid }),
  readerOpenContent: (hash, at) => invoke<ReaderContent>("reader_open_content", { hash, at }),
  searchInside: (query) => invoke<InsideResults>("search_inside", { query }),
  readerFind: (token, page, terms) => invoke<PageFind>("reader_find", { token, page, terms }),
  readerFindPages: (token, terms, from, until) => invoke<FindPages>("reader_find_pages", { token, terms, from, until: until ?? null }),
  readerOutline: (token) => invoke<OutlineItem[]>("reader_outline", { token }),

  readerClose: (token) => invoke<void>("reader_close", { token }),
  readerProgress: (token, position) => invoke<{ reading: ReadingStatus }>("reader_progress", { token, position }),
  readerSetRtl: (token, rtl) => invoke<void>("reader_set_rtl", { token, rtl }),
  // Pages come from the reader's own URI scheme, scoped to the open book's token:
  // archivist-page://localhost/<token>%2F<n> (Windows: http://archivist-page.localhost/…).
  readerPageUrl: (book, page, width, retry) => {
    const query = [width && `w=${Math.round(width)}`, retry && `retry=${retry}`].filter(Boolean).join("&");
    return convertFileSrc(`${book.token}/${page}`, PAGE_SCHEME) + (query ? `?${query}` : "");
  },
  readerEpubLoader: async (book) => {
    const url = (page: string) => convertFileSrc(`${book.token}/${page}`, PAGE_SCHEME);
    const failed = async (res: Response) => new Error((await res.text()) || "The book couldn't be read.");
    const res = await fetch(url("entries"));
    if (!res.ok) throw await failed(res);
    return epubLoader((await res.json()) as EpubEntry[], async (name) => {
      const file = await fetch(`${url("entry")}?n=${encodeURIComponent(name)}`);
      if (!file.ok) throw await failed(file);
      return file;
    });
  },
  itemSetReading: (uid, reading) => invoke<{ reading: ReadingStatus }>("item_set_reading", { uid, reading }),
  itemsSetReading: (target, reading) => invoke<void>("items_set_reading", { uids: [], ...target, reading }),
  itemSetCover: (uid, choice) => invoke<void>("item_set_cover", { uid, choice }),

  indexOverview: () => invoke<IndexOverview>("index_overview"),
  indexSetEnabled: (on, deleteIndex) => invoke<IndexOverview>("index_set_enabled", { on, delete: deleteIndex ?? null }),
  indexDismissPrompt: () => invoke<void>("index_dismiss_prompt"),
  indexPause: (paused) => invoke<void>("index_pause", { paused }),
  indexStatus: () => invoke<IndexProgress | null>("index_status"),
  onIndexProgress: (cb) => listen<IndexProgress>("index://progress", (e) => cb(e.payload)),
  indexPurgeUnused: () => invoke<number>("index_purge_unused"),
  indexesList: () => invoke<IndexList>("indexes_list"),
  indexesDelete: (folder) => invoke<IndexDeleted>("indexes_delete", { folder: folder ?? null }),
  indexForRoot: (root) => invoke<IndexEntry | null>("index_for_root", { root }),
  indexDeleteForRoot: (root) => invoke<number>("index_delete_for_root", { root }),

  async onMenu(cb) {
    const ids: MenuId[] = ["new-library", "open-library", "close-library", "delete-library", "rescan", "settings", "find", "toggle-inspector", "back", "forward"];
    const offs = await Promise.all(ids.map((id) => listen(`menu://${id}`, () => cb(id))));
    return () => offs.forEach((off) => off());
  },
  menuSetRecentDocuments: (items) => invoke<void>("menu_set_recent_documents", { items }),
  onOpenDocument: (cb) => listen<string>("menu://open-document", (e) => cb(e.payload)),
};
