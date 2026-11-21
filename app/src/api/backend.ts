import type {
  HistoryEntry,
  Item,
  ItemPage,
  ItemQuery,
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

export type Unlisten = () => void;

/** Everything the UI can ask of the core. Implemented by the Tauri and mock backends. */
export interface Backend {
  readonly kind: "tauri" | "mock";

  coreVersion(): Promise<string>;
  presets(): Promise<PresetInfo[]>;
  pickFolder(title: string): Promise<string | null>;

  libraryCreate(root: string, name: string, kind: string): Promise<LibraryInfo>;
  libraryOpen(root: string): Promise<LibraryInfo>;
  /** Release the open library (stops a running scan). */
  libraryClose(): Promise<void>;
  libraryRecent(): Promise<RecentLibrary[]>;
  libraryStats(): Promise<LibraryStats>;

  scanStart(): Promise<void>;
  scanCancel(): Promise<void>;
  onScanProgress(cb: (p: ScanProgress) => void): Promise<Unlisten>;

  itemsQuery(query: ItemQuery): Promise<ItemPage>;
  itemGet(uid: string): Promise<Item>;

  ontologyTree(): Promise<OntologyTree>;
  nodeCreate(type: string, name: string, parentId: number | null): Promise<OntologyNode>;
  nodeConfirm(id: number): Promise<void>;
  nodeRename(id: number, name: string): Promise<void>;
  nodeMerge(id: number, intoId: number): Promise<void>;
  nodeMove(id: number, parentId: number | null): Promise<void>;
  nodeReject(id: number): Promise<void>;

  proposalsList(): Promise<Proposals>;
  /** Accept proposals, optionally placing them under a different leaf node. Resolves to the number placed. */
  proposalAccept(ids: number[], nodeId?: number): Promise<number>;
  /** Accept every suggestion at least this confident (default: "Sure"). Resolves to the number accepted. */
  proposalAcceptAll(minConfidence?: number): Promise<number>;
  /** Leave items unsorted. Resolves to the number changed. */
  proposalReject(ids: number[]): Promise<number>;

  planBuild(): Promise<PlanPreview>;
  planApply(planId: string, exclude?: string[]): Promise<HistoryEntry>;
  planUndo(historyId: string): Promise<void>;
  onPlanProgress(cb: (p: PlanProgress) => void): Promise<Unlisten>;
  historyList(): Promise<HistoryEntry[]>;

  settingsGet(): Promise<LibrarySettings>;
  settingsSave(settings: LibrarySettings): Promise<LibraryInfo>;

  openPath(path: string): Promise<void>;
  revealPath(path: string): Promise<void>;

  /** Native menu items (`menu://<id>` events), e.g. "new-library", "settings". */
  onMenu(cb: (id: MenuId) => void): Promise<Unlisten>;
}

export type MenuId =
  | "new-library"
  | "open-library"
  | "close-library"
  | "rescan"
  | "settings"
  | "find"
  | "toggle-inspector";
