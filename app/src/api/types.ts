// Shared types for the Archivist frontend <-> Rust core boundary.
// Field names are camelCase on the wire (Rust side: #[serde(rename_all = "camelCase")]).
// See COMMANDS.md for the command contract.

/** Returned by library_create / library_open. Matches today's Rust struct. */
export interface LibraryInfo {
  root: string;
  name: string;
  /** Preset id: "comics" | "ttrpg" | "books" | "custom" | … */
  kind: string;
  /** Hierarchy levels (node type ids), e.g. ["publisher", "series"]. */
  levels: string[];
  template: string;
}

export interface PresetInfo {
  id: string;
  label: string;
  description: string;
}

export interface RecentLibrary {
  root: string;
  name: string;
  kind: string;
  /** ISO 8601 timestamp. */
  openedAt: string;
  itemCount?: number;
}

/**
 * inbox = no suggestion (unsorted), proposed = has a suggestion awaiting review,
 * accepted = has a place in the hierarchy but its files have not been moved yet,
 * filed = organized on disk.
 */
export type ItemStatus = "inbox" | "proposed" | "accepted" | "filed";

export interface NodeRef {
  id: number;
  /** Node type id, e.g. "publisher", "system", "genre". */
  type: string;
  name: string;
}

export type FileRole = "main" | "alt-format" | "supplement" | "extra";

export interface FileEntry {
  /** "b3:" + hex */
  hash: string;
  /** Relative to the library root, "/"-separated. */
  path: string;
  size: number;
  role: FileRole;
  preferred: boolean;
  mediaType: string;
  state: "present" | "pending" | "missing";
}

export interface Signal {
  /** "path" | "filename" | "filename tag" | "comicinfo" | "opf" | "pdfinfo" | "inferred" | "provider:<id>" | "user" */
  source: string;
  /** Level or field the clue is about: "publisher", "series", "volume", … */
  key: string;
  value: string;
  /** 0..1 */
  confidence: number;
  /** The clue in plain language, e.g. "Found “Marvel” in the folder name". */
  text?: string;
}

/** Lightweight row for grids and tables. */
export interface ItemSummary {
  uid: string;
  title: string;
  status: ItemStatus;
  /** Hierarchy breadcrumb, root first. Empty when unsorted. */
  path: NodeRef[];
  /** Free-form fields: volume, year, issue, isbn, category, author… */
  fields: Record<string, string>;
  /** Thumbnail URL (asset protocol) or null when none is cached. */
  thumb: string | null;
  fileCount: number;
  /** Total bytes of all files. */
  size: number;
  duplicate: boolean;
  missing: boolean;
}

export interface Item extends ItemSummary {
  files: FileEntry[];
  signals: Signal[];
  /** Free (non-hierarchical) tags. */
  tags: NodeRef[];
}

export type SmartList = "all" | "review" | "unsorted" | "duplicates" | "missing";

export interface ItemQuery {
  list?: SmartList;
  /** Restrict to a hierarchy node (includes descendants) or a free tag. */
  nodeId?: number;
  search?: string;
  sort?: "title" | "added" | "size";
  /** Opaque keyset cursor from a previous page. */
  cursor?: string | null;
  limit?: number;
}

export interface ItemPage {
  items: ItemSummary[];
  total: number;
  nextCursor: string | null;
}

export interface LibraryStats {
  all: number;
  review: number;
  unsorted: number;
  duplicates: number;
  missing: number;
  /** Items whose files are not where the template says they belong. */
  toOrganize: number;
  /** Items that have a place (accepted in review) but whose files were not moved yet. */
  accepted?: number;
}

export interface NodeType {
  id: string;
  label: string;
  /** true = part of the folder hierarchy (schema level), false = free tag. */
  hierarchical: boolean;
}

export interface OntologyNode {
  id: number;
  type: string;
  name: string;
  parentId: number | null;
  /** Number of items placed at or below this node. */
  count: number;
  /** Items with a pending suggestion at or below this node. */
  pending?: number;
  status: "confirmed" | "proposed";
}

export interface OntologyTree {
  types: NodeType[];
  nodes: OntologyNode[];
}

/** A suggested place in the hierarchy for one item. */
export interface ItemProposal {
  /** Item id (one suggestion per item). */
  id: number;
  /** The item as it will look once accepted (suggested title and fields). */
  item: ItemSummary;
  /** Suggested breadcrumb, root first. Nodes may be "proposed" (new). */
  suggestion: (NodeRef & { isNew: boolean })[];
  confidence: number;
  signals: Signal[];
  /** Original file name of the main file. */
  fileName: string;
}

/** A proposed new hierarchy node or tag waiting for confirmation. */
export interface NodeProposal {
  node: OntologyNode;
  /** Breadcrumb of the parent, root first. */
  parentPath: NodeRef[];
  itemCount: number;
  examples: string[];
  /** Existing nodes this looks similar to (merge candidates). */
  similar: NodeRef[];
}

export interface Proposals {
  items: ItemProposal[];
  nodes: NodeProposal[];
}

export interface PlanMove {
  itemUid: string;
  hash: string;
  from: string;
  to: string;
  size: number;
}

export interface PlanCollision {
  /** The target path several files would share. */
  target: string;
  sources: string[];
  reason: "same-name" | "case-only" | "exists";
}

export interface PlanPreview {
  id: string;
  moves: PlanMove[];
  collisions: PlanCollision[];
  /** Number of folders that will be created. */
  newFolders: number;
}

export interface PlanProgress {
  planId: string;
  done: number;
  total: number;
  current: string | null;
  phase: "applying" | "undoing" | "done" | "error";
  error?: string;
}

export interface HistoryEntry {
  id: string;
  /** ISO 8601 */
  appliedAt: string;
  moves: number;
  folders: number;
  status: "applied" | "undone" | "partial";
  /** Short human summary, e.g. "Marvel, Image and 3 more". */
  summary: string;
}

export interface ScanProgress {
  phase: "walking" | "hashing" | "analyzing" | "done" | "cancelled" | "error";
  done: number;
  total: number;
  currentPath: string | null;
  newItems: number;
  needsReview: number;
  /** Finer stage while "analyzing": "finishing" | "extracting" | "grouping" | "resolving" | "writing". */
  step?: string;
  error?: string;
}

export type ProviderKind = "builtin" | "llm" | "command";

export interface ProviderConfig {
  id: string;
  kind: ProviderKind;
  label: string;
  enabled: boolean;
  endpoint?: string;
  model?: string;
  command?: string[];
  /** Plain-language description of what the provider receives. */
  sends?: string;
}

export interface LibrarySettings {
  name: string;
  kind: string;
  levels: string[];
  template: string;
  fallback: string;
  filingMode: "move" | "catalog-only";
  ignore: string[];
  providers: ProviderConfig[];
}
