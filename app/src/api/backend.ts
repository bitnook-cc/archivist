import type { EpubLoader } from "./epub";
import type {
  BackupRef,
  BackupRestored,
  TakenOver,
  CloudAction,
  CloudPlan,
  CloudProgress,
  CloudScope,
  Facet,
  FacetCounts,
  AssistantImported,
  AssistantStatus,
  ClientConnected,
  McpClient,
  McpClientId,
  FilingResult,
  ForgetReport,
  OpenOutcome,
  HistoryEntry,
  Item,
  ItemPage,
  ItemQuery,
  ItemTag,
  LeftoverPreview,
  Leftovers,
  LeftoversReport,
  LibraryInfo,
  LibrarySettings,
  LibraryDeleted,
  LibraryStats,
  OntologyNode,
  OntologyTree,
  PlanPreview,
  PlanProgress,
  PresetInfo,
  Proposals,
  ContentAt,
  IndexDeleted,
  IndexEntry,
  IndexList,
  IndexOverview,
  IndexProgress,
  OutlineItem,
  PageFind,
  FindPages,
  ReaderBook,
  ReaderContent,
  InsideQuery,
  InsideResults,
  ReaderPosition,
  ReadingStatus,
  ReadingTarget,
  Show,
  FolderGuess,
  CoverChoice,
  RecentLibrary,
  ScanProgress,
  Lookups,
  AiModel,
  AiService,
  LookupDraft,
  LookupProgress,
  LookupScope,
  ServicePage,
  TagValue,
  BulkTagReport,
  FolderInfo,
  LibraryFolder,
  FolderTag,
  SelectionTag,
  SubfolderTag,
  TagRule,
  ThumbReady,
  UpdateInfo,
} from "./types";

export type Unlisten = () => void;

/** Everything the UI can ask of the core. Implemented by the Tauri and mock backends. */
export interface Backend {
  readonly kind: "tauri" | "mock";

  coreVersion(): Promise<string>;
  presets(): Promise<PresetInfo[]>;
  /** Native folder dialog (shown by the core; library commands only accept folders picked here or on the recent list). */
  pickFolder(title: string): Promise<string | null>;
  /** What the picked folder seems to hold, to suggest a type for a new library. */
  folderGuess(root: string): Promise<FolderGuess>;

  /** `organize`: suggest places and organize files (off by default: a searchable catalog). */
  libraryCreate(root: string, name: string, kind: string, organize?: boolean): Promise<LibraryInfo>;
  /** `force`: open even though another computer seems to have it open. */
  libraryOpen(root: string, force?: boolean): Promise<OpenOutcome>;
  /** Restore the newest-or-chosen backup of a library that couldn't be opened, then open it. */
  /** `force`: restore even though another computer seems to have the library open ("Restore anyway"). */
  libraryRestoreBackup(root: string, id: string, force?: boolean): Promise<OpenOutcome>;
  /** Open a library whose records are missing with new, empty ones ("Start new, empty records"). */
  libraryNewCatalog(root: string, force?: boolean): Promise<OpenOutcome>;
  /** Another computer took the open library over; it was closed here. */
  /** Files in the open library's folders changed: a scan would find something. */
  onFilesChanged(cb: (e: { session: number }) => void): Promise<Unlisten>;
  onTakenOver(cb: (e: TakenOver) => void): Promise<Unlisten>;
  /** Release the open library (stops a running scan). */
  libraryClose(): Promise<void>;
  /**
   * Delete the open library: its `.archivist` folder and its search index on this computer (the files stay).
   * Rejects (library still open) while busy, while an Organize run is interrupted or another computer has it open.
   */
  libraryDelete(): Promise<LibraryDeleted>;
  libraryRecent(): Promise<RecentLibrary[]>;
  libraryRecentRemove(root: string): Promise<void>;
  libraryStats(): Promise<LibraryStats>;

  /** `auto`: started by itself after files changed (shown quietly). */
  scanStart(auto?: boolean): Promise<void>;
  scanCancel(): Promise<void>;
  /** Rescan and mark vanished files missing (after the user confirmed a suspicious vanish). */
  scanConfirmMissing(): Promise<void>;
  /** The running scan's latest progress, or null. */
  scanStatus(): Promise<ScanProgress | null>;
  onScanProgress(cb: (p: ScanProgress) => void): Promise<Unlisten>;

  itemsQuery(query: ItemQuery): Promise<ItemPage>;
  itemGet(uid: string): Promise<Item>;
  /** The shows of a TV library with counts and what to watch next. */
  showsList(): Promise<Show[]>;
  /** Covers rendered in the background (after a scan), in batches. */
  onThumbsReady(cb: (items: ThumbReady[]) => void): Promise<Unlisten>;

  ontologyTree(): Promise<OntologyTree>;
  /** A value of `type` (values are unique per type: an existing name is returned). */
  nodeCreate(type: string, name: string): Promise<OntologyNode>;
  nodeConfirm(id: number): Promise<void>;
  nodeRename(id: number, name: string): Promise<void>;
  nodeMerge(id: number, intoId: number): Promise<void>;
  nodeReject(id: number): Promise<void>;

  proposalsList(): Promise<Proposals>;
  /**
   * Accept proposals, optionally placing them at a different place (a tree row's `path`). `teach`: extracted
   * values the user asked to always file under that place. Resolves to the number placed.
   */
  proposalAccept(ids: number[], place?: number[], teach?: string[]): Promise<number>;
  /** Accept every suggestion at least this confident (default: "Sure"). Resolves to the number accepted. */
  proposalAcceptAll(minConfidence?: number): Promise<number>;
  /** Leave items unsorted. Resolves to the number changed. */
  proposalReject(ids: number[]): Promise<number>;
  /** Place an item under a path of names (outermost first), creating missing values. Resolves to the place's values. */
  itemAssignPath(uid: string, names: string[], teach?: string[]): Promise<number[]>;
  /** Take back a placement that waits for Organize; the item gets a suggestion again. */
  itemsUnplace(uids: string[]): Promise<void>;
  /**
   * "Remove from library": forget the missing files of these items (of every item with one when
   * omitted) and delete the items left without a file. Files on disk are never touched.
   */
  itemsForgetMissing(uids?: string[]): Promise<ForgetReport>;

  /** Settings › Assistant: permission to read files, progress, and how an MCP client starts the server. */
  assistantStatus(): Promise<AssistantStatus>;
  /** Let the assistant read the open library's files on this computer, or not. */
  assistantAllow(allow: boolean): Promise<AssistantStatus>;
  /** The MCP apps on this computer (Claude Desktop, Claude Code, Codex, Cursor, VS Code), and whether each starts Archivist. */
  assistantClients(): Promise<McpClient[]>;
  /** Set an MCP app up to start Archivist. Rejects with a sentence when it can't (and what to do instead). */
  assistantConnect(client: McpClientId): Promise<ClientConnected>;
  /** Forget every answer of the assistant (its tags go; every item is pending again). Resolves to the tags removed. */
  assistantReset(): Promise<number>;
  /** The assistant's answers were applied. */
  onAssistantImported(cb: (e: AssistantImported) => void): Promise<Unlisten>;
  /** Suggestions followed the last placements (a moment after them). */
  onSuggested(cb: (e: { session: number }) => void): Promise<Unlisten>;
  /** Keep a late file in (or add it to) its item, or make it an item of its own. Resolves to the item it belongs to. */
  attachmentDecide(hash: string, keep: boolean): Promise<string>;

  /** All tag groups, also empty ones, in display order (Decade last: derived, not editable). */
  facetsList(): Promise<Facet[]>;
  /** Add a tag group by its label ("Universe"); resolves to the new group. */
  facetAdd(label: string): Promise<Facet>;
  facetRename(id: string, label: string): Promise<void>;
  /** Remove a tag group and all its tags. Resolves to the number of items that lost tags. */
  facetRemove(id: string): Promise<number>;
  /**
   * "Browse by": tag groups with value counts for the items `query` lists (its `tags` filters applied, except
   * a group's own filters for that group's counts). Only groups with values. `facet`: only that group;
   * `limit`: values per group (default 8).
   */
  facetCounts(query: ItemQuery, facet?: string, limit?: number): Promise<FacetCounts[]>;
  /** Values of a tag group (type-ahead, Settings › Tags): names starting with `search` (words), most used first. */
  tagValues(facet: string, search?: string, limit?: number): Promise<TagValue[]>;
  /** Add a tag to an item (an existing value of the group, else a new one). */
  itemTagAdd(uid: string, facet: string, name: string): Promise<ItemTag>;
  /** Remove a tag from an item; it is never added back by re-reading the file or a look-up. */
  itemTagRemove(uid: string, id: number): Promise<void>;
  /** Remove every tag that came from `source` (e.g. "provider:comicvine"). Resolves to the number removed. */
  tagsRemoveSource(source: string): Promise<number>;
  /** Applied tags per source (e.g. { "provider:comicvine": 120, "comicinfo": 840 }). */
  tagSourceCounts(): Promise<Record<string, number>>;

  /** The library's additional folders and whether each is there. */
  libraryFolders(): Promise<LibraryFolder[]>;
  /** Make a folder (from `pickFolder`) part of the library and scan it; returns its name. */
  libraryFolderAdd(path: string): Promise<string>;
  /** Say where an additional folder is on this computer (from `pickFolder`), and scan it. */
  libraryFolderLocate(name: string, path: string): Promise<void>;
  /** Take an additional folder out of the library; its files stay on disk. */
  libraryFolderRemove(name: string): Promise<ForgetReport>;
  /** The library's folders on disk that hold items, by path, with how many items are under each. */
  foldersList(): Promise<FolderInfo[]>;
  /** Open a folder of the library (one `foldersList` gives) in the file manager. */
  openFolder(path: string): Promise<void>;
  /** The tags the items `uids` have, and on how many of them (most common first). */
  selectionTags(uids: string[]): Promise<SelectionTag[]>;
  /** Tag the items `uids` as the user (a type replaces each item's type). */
  itemsTagAdd(uids: string[], facet: string, name: string): Promise<{ tag: ItemTag; report: BulkTagReport }>;
  /** Remove a tag from the items `uids`; it stays removed. Resolves to how many had it. */
  itemsTagRemove(uids: string[], id: number): Promise<number>;
  /** "Tag by subfolder": what each folder directly in `folder` ("" = the library folder) would get in `facet`. */
  subfolderTags(folder: string, facet: string): Promise<SubfolderTag[]>;
  /** Tag everything under each folder with its value. `keep`: as folder rules, so files added later get it too. */
  foldersTag(facet: string, folders: FolderTag[], keep: boolean): Promise<BulkTagReport>;
  tagRulesList(): Promise<TagRule[]>;
  /** Remove a folder rule; its tags go too unless `keepTags` (then they become the user's). Resolves to how many items had them. */
  tagRuleRemove(id: number, keepTags: boolean): Promise<number>;

  planBuild(): Promise<PlanPreview>;
  /** Resolves when finished. `exclude`: item uids to leave out. */
  planApply(planId: string, exclude?: string[]): Promise<FilingResult>;
  planUndo(historyId: string): Promise<FilingResult>;
  /** Stop the running organize/undo after the current file. */
  planCancel(): Promise<void>;
  onPlanProgress(cb: (p: PlanProgress) => void): Promise<Unlisten>;
  historyList(): Promise<HistoryEntry[]>;
  /** Interrupted runs to finish or put back. */
  journalPending(): Promise<HistoryEntry[]>;
  journalResume(id: string): Promise<FilingResult>;
  journalRollback(id: string): Promise<FilingResult>;
  /** Take over an interrupted run another computer started, after the user said yes. */
  journalAdopt(id: string): Promise<void>;
  /** Copies of Organize records under another name (a sync service's conflict copies). */
  journalStrays(): Promise<string[]>;
  /** The folders Organize left behind. */
  leftoversFind(): Promise<Leftovers>;
  /** Move folders of the last `leftoversFind`, and single files (full paths) of its kept folders, to the Recycle Bin. `planCancel` stops it. */
  leftoversClean(folders: string[], files: string[]): Promise<LeftoversReport>;
  onLeftoversProgress(cb: (p: { done: number; total: number }) => void): Promise<Unlisten>;
  /** Show a file of the last `leftoversFind`. */
  leftoversPreview(path: string): Promise<LeftoverPreview>;

  settingsGet(): Promise<LibrarySettings>;
  settingsSave(settings: LibrarySettings): Promise<LibraryInfo>;
  /** Catalog snapshots of the open library, newest first. */
  backupsList(): Promise<BackupRef[]>;
  /** Put the open library's catalog back to a snapshot (closes and reopens it). */
  backupRestore(id: string): Promise<BackupRestored>;

  /** Look-ups (tag providers) with this computer's permission. */
  providersList(): Promise<Lookups>;
  /**
   * Allow a look-up on this computer, for the definition the user was shown. The app asks the user to
   * confirm in a system dialog first; after "Cancel" the list comes back unchanged.
   */
  providerAllow(id: string, configHash: string): Promise<Lookups>;
  providerRevoke(id: string): Promise<Lookups>;
  /** Save a key in the system keychain for the address (`keyFor`) the user was shown. */
  providerSetKey(id: string, keyFor: string, key: string): Promise<Lookups>;
  providerClearKey(id: string, keyFor: string): Promise<Lookups>;
  /** Save a Metron user name and password in the system keychain (for `keyFor` as shown). Removed with `providerClearKey`. */
  providerSetLogin(id: string, keyFor: string, user: string, password: string): Promise<Lookups>;
  /** Open a look-up service's sign-up page in the system browser. */
  openServicePage(page: ServicePage): Promise<void>;
  /** Add an AI model or Open Library (still needs "Allow on this computer"). */
  /** The models of an AI service, for a key just typed or (when empty) the one saved for it. */
  providerModels(service: AiService, key: string): Promise<AiModel[]>;
  providerAdd(draft: LookupDraft): Promise<{ id: string; list: Lookups }>;
  providerRemove(id: string): Promise<Lookups>;
  /** Ask the allowed look-ups after each scan. */
  providersSetAuto(auto: boolean): Promise<Lookups>;
  /** Ask the allowed look-ups in the background (`providers://progress`). */
  providersRun(scope: LookupScope): Promise<void>;
  providersCancel(): Promise<void>;
  /** The running look-up's latest progress, or null. */
  providersStatus(): Promise<LookupProgress | null>;
  onProvidersProgress(cb: (p: LookupProgress) => void): Promise<Unlisten>;

  /** A newer version on GitHub Releases, or null (none, or this build can't update itself). */
  updateCheck(): Promise<UpdateInfo | null>;
  /** Download the update found by `updateCheck` (quietly, in the background). */
  updateDownload(): Promise<void>;
  /** Install the downloaded update and restart. Refused while files are being organized. */
  updateRestart(): Promise<void>;

  openPath(path: string): Promise<void>;
  revealPath(path: string): Promise<void>;

  /** What downloading (or freeing up) the files of `scope` would do, for the confirmation. */
  cloudPlan(action: CloudAction, scope: CloudScope): Promise<CloudPlan>;
  /** Start it in the background (`cloud://progress`); a rescan follows when it's done. */
  cloudStart(action: CloudAction, scope: CloudScope): Promise<void>;
  /** Stop: a download stops after the current piece (that file goes back online-only); freeing up stops waiting. */
  cloudCancel(): Promise<void>;
  /** The running request's latest progress, or null. */
  cloudStatus(): Promise<CloudProgress | null>;
  onCloudProgress(cb: (p: CloudProgress) => void): Promise<Unlisten>;

  /** Open an item in the reader (marks an unmarked item "Reading"). Rejects with a plain sentence when it can't be shown. */
  readerOpen(uid: string): Promise<ReaderBook>;
  /**
   * Open a file *of content `hash`* (a search hit or a citation) at `at`: not the item's preferred
   * file. A replaced file opens its newest version (`newerVersion`); online-only content answers
   * `online-only` so the reader can offer the download. Rejects with a plain sentence otherwise.
   */
  readerOpenContent(hash: string, at: ContentAt): Promise<ReaderContent>;
  /**
   * Search inside the books (the "Inside files" scope): pages grouped by book, best first. Resolves to
   * `off` when search inside files is off for this library on this computer.
   */
  searchInside(query: InsideQuery): Promise<InsideResults>;
  /** Where `terms` are on page `page` of an open PDF (no matches for other books). */
  readerFind(token: string, page: number, terms: string[]): Promise<PageFind>;
  /** The reader's own find (no index needed): the pages of an open PDF with `terms`, from page `from` up to `until` (the end), for a moment; call again from `next`. */
  readerFindPages(token: string, terms: string[], from: number, until?: number): Promise<FindPages>;
  /** The bookmarks of an open PDF, for the contents panel (empty for other books, or when there are none). */
  readerOutline(token: string): Promise<OutlineItem[]>;
  /** Close a book: its page URLs stop working. */

  readerClose(token: string): Promise<void>;
  /** Remember where the reader is; reaching the end marks the item "Read" (never taken back automatically). */
  readerProgress(token: string, position: ReaderPosition): Promise<{ reading: ReadingStatus }>;
  /** Read right to left (manga), remembered for the book's series. */
  readerSetRtl(token: string, rtl: boolean): Promise<void>;
  /** URL of page `page` (from 0); PDFs are drawn `width` device pixels wide. */
  /** `retry` (1, 2, …): the page couldn't be shown and is asked for again; a new number is a new request. */
  readerPageUrl(book: ReaderBook, page: number, width?: number, retry?: number): string;
  /** The files of an open EPUB, read one at a time as the renderer asks for them. */
  readerEpubLoader(book: ReaderBook): Promise<EpubLoader>;
  /** Set an item's reading status (Details). */
  itemSetReading(uid: string, reading: ReadingStatus): Promise<{ reading: ReadingStatus }>;
  /** Set the reading status of several items at once. */
  itemsSetReading(target: ReadingTarget, reading: ReadingStatus): Promise<void>;
  /** Choose which cover an item shows (Details): its file's own or the online one. */
  itemSetCover(uid: string, choice: CoverChoice): Promise<void>;

  /** Search inside files for the open library on this computer: estimate, status, the one-time prompt. */
  indexOverview(): Promise<IndexOverview>;
  /** Turn reading the text on (starts in the background) or off; off with `deleteIndex` also deletes the index. */
  indexSetEnabled(on: boolean, deleteIndex?: boolean): Promise<IndexOverview>;
  /** "Not now": the one-time prompt doesn't come back for this library on this computer. */
  indexDismissPrompt(): Promise<void>;
  /** Pause or resume reading the text (it stops between books). */
  indexPause(paused: boolean): Promise<void>;
  /** The running pass's latest progress, or null. */
  indexStatus(): Promise<IndexProgress | null>;
  onIndexProgress(cb: (p: IndexProgress) => void): Promise<Unlisten>;
  /** "Delete unused text now": the text of files no longer in the library goes at once. Resolves to the number of files. */
  indexPurgeUnused(): Promise<number>;
  /** Every search index on this computer, with the space they take. */
  indexesList(): Promise<IndexList>;
  /** Delete one search index (by folder) or all of them; indexing is turned off for their libraries. */
  indexesDelete(folder?: string): Promise<IndexDeleted>;
  /** The search index of a library on the recent list, if this computer has one. */
  indexForRoot(root: string): Promise<IndexEntry | null>;
  /** Delete the search index of a library on the recent list (before it is forgotten). Resolves to the bytes freed. */
  indexDeleteForRoot(root: string): Promise<number>;

  /** Native menu items (`menu://<id>` events), e.g. "new-library", "settings". */
  onMenu(cb: (id: MenuId) => void): Promise<Unlisten>;
  /** Fill File › Open Recent Document (the most recently read first). */
  menuSetRecentDocuments(items: { uid: string; title: string }[]): Promise<void>;
  /** File › Open Recent Document: a document to open. */
  onOpenDocument(cb: (uid: string) => void): Promise<Unlisten>;
}

export type MenuId =
  | "new-library"
  | "open-library"
  | "close-library"
  | "delete-library"
  | "rescan"
  | "settings"
  | "find"
  | "toggle-inspector"
  | "back"
  | "forward";
