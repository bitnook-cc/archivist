// Shared types for the Archivist frontend <-> Rust core boundary.
// Field names are camelCase on the wire (Rust side: #[serde(rename_all = "camelCase")]).
// See COMMANDS.md for the command contract.

/** Returned by library_create / library_open. Matches today's Rust struct. */
export interface LibraryInfo {
  root: string;
  name: string;
  /** Preset id: "comics" | "ttrpg" | "books" | "movies" | "tv" | "custom" | … */
  kind: string;
  /** Folder levels, outermost first, e.g. ["publisher", "series"]. Includes tag groups used as folder levels. */
  levels: string[];
  /** The levels that are tag groups (facets) rather than places, e.g. ["universe"]. */
  tagLevels: string[];
  template: string;
  /**
   * Files are moved into folders when the user organizes. Off (the default for new libraries),
   * they stay where they are, and places exist only in Archivist: nothing about moving is shown.
   */
  organize: boolean;
  /** The kinds of item this library holds (`[types]`, a closed list; design §4.2), in order. */
  types: string[];
  /** Types left out of the lists unless shown (Map, Token). */
  hiddenTypes: string[];
  /** File extensions the scan looks for (empty: every file). */
  extensions: string[];
  /** What the user should know about this library, found when it was opened. */
  warnings: LibraryWarning[];
  /**
   * This opening of the library (S13). Calls name it, and changes are refused once another
   * library (or this one again) was opened; events carry it.
   */
  session: number;
}

/**
 * sync-folder = inside Dropbox / OneDrive / iCloud Drive; network-share = on a network drive;
 * conflict-copy = a sync client left a copy of the catalog; took-over = another computer had it
 * open but went quiet; not-closed-cleanly = the last session here ended abruptly.
 */
export type LibraryWarning =
  | { kind: "sync-folder" }
  | { kind: "network-share" }
  | { kind: "conflict-copy"; file: string }
  | { kind: "took-over"; host: string; since: number }
  | { kind: "not-closed-cleanly" }
  /** The backup taken on open failed (full disk, a sync client holding a file); the library opened anyway. */
  | { kind: "snapshot-failed"; detail: string }
  /** A restore was interrupted last time and has been finished or undone. */
  | { kind: "restore-recovered" };

/** `library://taken-over`: another computer took the library (opening `session`) over; it was closed here. */
export interface TakenOver {
  session: number;
  host: string;
}

/** A catalog snapshot. */
export interface BackupRef {
  id: string;
  /** ISO 8601 */
  createdAt: string;
  size: number;
}

/** Result of opening a library: opened, or a problem the user can resolve. */
export type OpenOutcome =
  | { kind: "opened"; info: LibraryInfo }
  /** Another computer has it open. Retry with `force` ("Open anyway"). */
  | { kind: "open-elsewhere"; host: string; since: string }
  /** The catalog can't be used; `backup` is the newest snapshot, if any. */
  | { kind: "catalog-damaged"; wrongLibrary: boolean; /** The records aren't there at all. */ missing: boolean; backup: BackupRef | null }
  /** `backup_restore` only: the library was closed and couldn't be opened again. */
  | { kind: "closed"; message: string };

/** `library_delete`: what was deleted. With `error`, the library was closed but not deleted. */
export interface LibraryDeleted {
  name: string;
  root: string;
  /** Bytes of the search index deleted on this computer. */
  indexBytes: number;
  /** Bytes of `.archivist` freed. */
  metaBytes: number;
  /** What a program still held and could not be removed (no longer a library), if anything. */
  leftover: string | null;
  error: string | null;
}

/** `backup_restore`: where the library is now (opened again, or closed), and why the restore failed if it did (S16). */
export interface BackupRestored {
  outcome: OpenOutcome;
  error: string | null;
}

/** `thumbs://ready`: items that have a cover now (URLs the webview can load). */
export interface ThumbReady {
  uid: string;
  thumb: string;
  thumbLarge: string | null;
}

/** An app update found on GitHub Releases. */
export interface UpdateInfo {
  version: string;
  notes: string | null;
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
  /** False when the folder can't be reached right now (e.g. an unplugged drive). */
  available: boolean;
}

/**
 * inbox = no suggestion (unsorted), proposed = has a suggestion awaiting review,
 * accepted = has a place in the hierarchy but its files have not been moved yet,
 * filed = organized on disk.
 */
/** `kept`: in a folder left as it is (Settings › Organizing): never placed, never moved. */
export type ItemStatus = "inbox" | "proposed" | "kept" | "accepted" | "filed";

export interface NodeRef {
  id: number;
  /** Node type id, e.g. "publisher", "system", "genre". */
  type: string;
  name: string;
}

/** `page`: an image of an item that is a folder of images, other than its main one. */
export type FileRole = "main" | "alt-format" | "supplement" | "extra" | "page";

export interface FileEntry {
  /** "b3:" + hex; "" for an online-only file that was never read (no content known yet). */
  hash: string;
  /** Relative to the library root, "/"-separated. */
  path: string;
  size: number;
  role: FileRole;
  preferred: boolean;
  mediaType: string;
  /** pending = online-only: a cloud file (Dropbox, OneDrive, iCloud) that isn't on this computer. */
  state: "present" | "pending" | "missing";
  /** What the file is ("PDF", "CBZ", "JPG"): from its content, else (unknown content, online-only) its extension. */
  format: string | null;
  /** The file's extension when it names another type than the content: "cbr" for a ZIP named .cbr. */
  namedAs: string | null;
}

/** A file type as the library shows it (see `FileEntry.format` / `namedAs`). */
export interface FileFormat {
  format: string;
  namedAs: string | null;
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
  /** Small (256 px) cover URL (asset protocol), or null: a generated cover is shown. */
  thumb: string | null;
  /** Large (512 px) cover URL for the inspector and quick preview. */
  thumbLarge: string | null;
  fileCount: number;
  /** Total bytes of all files. */
  size: number;
  duplicate: boolean;
  missing: boolean;
  /**
   * Nothing of it is on this computer: its files are online-only cloud files. Usually a file that was
   * never read (titled and placed by its name only, no cover); Organize leaves it where it is.
   */
  onlineOnly: boolean;
  /** Reading status: not started, being read, finished. */
  reading: ReadingStatus;
  /** How far it was read in the app (0..1), or null when it was never opened here. */
  progress: number | null;
  /** The reader it opens in, or null when the app can't show it (it opens in another app). */
  readKind: ReadKind | null;
  /**
   * File types of its main and alternative-format files, the preferred one first, each once
   * (CBZ + PDF of the same volume: two). Extras and supplements are left out. May be empty.
   */
  formats: FileFormat[];
  /**
   * What is known about it, for lists: its fields over suggested ones over what its files and
   * their names say (`year`, `author`, `quality`, `show`, `season`, `code`, `episode_title`, …).
   */
  facts: Record<string, string>;
  /** Folder of its main file, relative to the library ("": the library folder). */
  folder: string;
  /** When it was first seen (ISO). */
  added: string;
}

export interface Season {
  name: string;
  episodes: number;
  watched: number;
}

/** `shows_list`: a show of a TV library. */
export interface Show {
  /** Names it in `ItemQuery.show`; "" for videos of no show (listed last). */
  key: string;
  name: string;
  episodes: number;
  watched: number;
  watching: number;
  /** In order, specials and extras last. */
  seasons: Season[];
  coverUid: string;
  /** The next episode to watch, for a show that was begun and isn't finished. */
  next: { uid: string; code: string | null; title: string | null } | null;
  /** The show's poster, else its first episode's cover. */
  thumb: string | null;
  nextThumb: string | null;
}

/** `folder_guess`: what a folder seems to hold, by its files' names. */
export interface FolderGuess {
  /** The preset that fits, or null when the folder doesn't say. */
  kind: string | null;
  mostly: "videos" | "comics" | "ebooks" | "pdfs" | "images" | "audio" | null;
  count: number;
  files: number;
}

/** What `items_set_reading` changes: these items, or a show's episodes (all, or one season's). */
export type ReadingTarget = { uids: string[] } | { show: string; season?: string };

export type ReadingStatus = "unmarked" | "reading" | "read";
export type ReadKind = "comic" | "image" | "pdf" | "epub";

/** `reader_open`: a book open in the reader. Its pages are fetched by URL (`Backend.readerPageUrl`). */
export interface ReaderBook {
  /** Names this open book in page URLs; dies when it is closed. */
  token: string;
  uid: string;
  kind: ReadKind;
  title: string;
  /** Page count (0 for an EPUB, which paginates itself). */
  pages: number;
  /** PDF page sizes in points, [width, height] (empty for other kinds). */
  sizes: [number, number][];
  /** Where the reader left off: a page index as text, or an EPUB CFI. */
  position: string | null;
  /** The reading status now ("reading" after opening an unmarked item). */
  reading: ReadingStatus;
  /** Read right to left (manga), remembered for the series. */
  rtl: boolean;
  /** The file being read, library-relative (for "Open in your app"). */
  path: string;
  /**
   * Opened from a search hit or a citation: looking something up is not reading, so the reading
   * status and the saved position stay as they are (the shell ignores progress for it).
   */
  lookup: boolean;
}

/**
 * Where `reader_open_content` opens a file: a physical page index (PDF, comic), or an EPUB spine
 * item and a character offset into that spine document's text content (text nodes under `<body>`
 * in document order, script and style left out).
 */
export type ContentAt = { page: number } | { spine: number; offset: number };

/** `reader_open_content`: the book opened at `at`, or why it can't be opened right away. */
export type ReaderContent =
  | {
      state: "open";
      book: ReaderBook;
      /** Where to show it (a page is clamped to the book's pages). */
      at: ContentAt;
      /** The content was replaced at its path: this is the newest version that is here, and the page may have moved. */
      newerVersion: boolean;
    }
  /** Online-only: offer the usual download (with consent), never download silently. */
  | { state: "online-only"; uid: string; title: string };

/** `search_inside`: what to search for inside the books, and where (the browser's view and tag filters). */
export interface InsideQuery {
  text: string;
  list?: SmartList;
  /** As `ItemQuery.place`. */
  place?: number[];
  /** As `ItemQuery.tags`: `t:<tag id>`, `d:<decade>`, `f:<file type>`. */
  tags?: string[];
  /** As `ItemQuery.folder`. */
  folder?: string;
  reading?: ReadingStatus;
  /** Only this item: "more in this book". */
  itemUid?: string;
  /** Books (default 50) and pages per book (default 3). */
  books?: number;
  pagesPerBook?: number;
}

/** A page reference that stays valid: the full content hash and the physical page index. */
export interface InsideCitation {
  hash: string;
  /** 0-based physical page index (PDF); null for an EPUB or text section (see `at`). */
  page: number | null;
  /** The printed page number ("195", "iv"), when the PDF has one. */
  label: string | null;
  /** Machine form `b3:<hash>#p=<page>`. */
  cite: string;
}

/** One matching page. */
export interface InsidePage {
  citation: InsideCitation;
  /** Where the reader opens it (`readerOpenContent`). */
  at: ContentAt;
  /** Outline path of the page ("Chapter 9: Combat › Grappling"). */
  heading: string | null;
  /** About 300 characters around the matches. */
  snippet: string;
  /** [start, end) character offsets of the matched words in `snippet`. */
  highlights: [number, number][];
  /** Matched words on the whole page. */
  matches: number;
  /** A file of this content that is here (library-relative), if any. */
  path: string | null;
  /** "PDF", "EPUB". */
  fileType: string | null;
  /** No file of this content is on this computer: opening offers the download. */
  onlineOnly: boolean;
  /** Places this same content is at (duplicates show once). */
  copies: number;
}

/** One book (item) with its best pages. */
export interface InsideBook {
  itemUid: string;
  title: string;
  /** Place in the hierarchy, outermost first. */
  place: string[];
  onlineOnly: boolean;
  matchedPages: number;
  /** More pages matched than are shown: "more in this book". */
  morePages: boolean;
  pages: InsidePage[];
}

/** `search_inside`: search inside files is off on this computer, or what was found. */
export type InsideResults =
  | { state: "off" }
  | {
      state: "results";
      /** The query as understood (corrections applied). */
      query: string;
      books: InsideBook[];
      moreBooks: boolean;
      /** Misspelled words searched as close spellings instead. */
      corrections: { from: string; to: string }[];
      /** Files the filters allowed. */
      searched: number;
      /** Still reading the text of some files: the results are partial. */
      indexing: { indexed: number; eligible: number } | null;
    };

/** One place a term was found on a PDF page. */
export interface PageMatch {
  /** Index into the terms that were searched for. */
  term: number;
  /** [left, top, right, bottom] as fractions (0..1) of the page as drawn, from its top-left corner. */
  rects: [number, number, number, number][];
}

/** `reader_outline`: one bookmark of an open PDF (its table of contents), in document order. */
export interface OutlineItem {
  title: string;
  /** 0 for the top level. */
  depth: number;
  /** The physical page it points at (0-based), or null when it points nowhere in this file. */
  page: number | null;
}

/** `reader_find`: matches on one page, in reading order. */

export interface PageFind {
  matches: PageMatch[];
  /** The search stopped early (too many matches, or out of time on the page). */
  truncated: boolean;
}

/** `reader_find_pages`: the pages of an open PDF with matches (from `from` up to `until`), searched for a moment at a time. */
export interface FindPages {
  found: { page: number; matches: number }[];
  /** The page to carry on from, or null when the book was searched to the end. */
  next: number | null;
  pages: number;
}

/** `reader_progress`: where the reader is. */
export interface ReaderPosition {
  /** Page index as text, or an EPUB CFI. */
  position: string;
  page?: number | null;
  pages?: number | null;
  /** 0..1 */
  fraction: number;
  /** The last page (or the end of the book) is showing: the item becomes "Read". */
  finished?: boolean;
}

export interface Item extends ItemSummary {
  files: FileEntry[];
  signals: Signal[];
  /** Tags on the item (applied ones only), all tag groups; group them by `facet`. */
  tags: ItemTag[];
  /**
   * Details (one value per item): the item's fields over the suggested ones, string values. Keys like
   * "year" (release year), "series_year" (series start year), "pages", "issue", "volume", "isbn", "subtitle".
   */
  details: Record<string, string>;
  /** Placed by itself because the match was sure, and not moved yet: `itemsUnplace` takes it back for good. */
  matched: boolean;
  /** The product this item is a part of (a map of an adventure; design §6.5). */
  partOf: ItemLink | null;
  /** Its parts: the maps, tokens and handouts of a product. */
  parts: ItemLink[];
  /** What Details can offer for its files: download them, or free up space. */
  cloud: ItemCloud;
  /** Its own cover and an online one, and which is shown; null: no file on this computer. */
  cover: ItemCover | null;
}

/** Which cover an item shows: `auto` = the file's own, else the online one. */
export type CoverChoice = "auto" | "file" | "online";

/**
 * An item's covers. An online cover is downloaded by a look-up (Open Library, by ISBN) only for
 * books whose file has no cover of its own; the user can switch between the two.
 */
export interface ItemCover {
  /** The file has a cover of its own (cached). */
  file: boolean;
  /** An online cover was downloaded. */
  online: boolean;
  choice: CoverChoice;
  /** What is shown; null: a generated cover. */
  shown: "file" | "online" | null;
}

// ---- Cloud files: download / free up space ------------------------------------------------

/** download = bring online-only files to this computer and keep them here; free-up = make them online-only again. */
export type CloudAction = "download" | "free-up";

/** Which files a request is about: an item selection, or every online-only file of the library. */
export type CloudScope = { kind: "items"; uids: string[] } | { kind: "online-only" };

/** `Item.cloud`. */
export interface ItemCloud {
  /** Bytes to download, when some of its files are online-only and can be downloaded; else null. */
  download: number | null;
  /** Bytes to free up, when its files are on this computer in a cloud folder that supports it; else null. */
  freeUp: number | null;
  /** Its files are in a Dropbox or OneDrive folder on a Mac: only Finder can free up space ("Remove Download"). */
  useFinder: boolean;
}

/** `cloud_plan`: what a request would do, for its confirmation. */
export interface CloudPlan {
  action: CloudAction;
  /** Files it would download or free up (only those it applies to). */
  files: number;
  /** Their total size (online-only files report their full size). */
  bytes: number;
  /** Items they belong to. */
  items: number;
  /** Download: bytes free on the library's drive, if known. */
  freeBytes: number | null;
  /** Free up: titles of items being read (started and not finished, or open in the reader), the first few. */
  inUse: string[];
  inUseCount: number;
  /** Files in a cloud folder that can't be done from here. */
  unsupported: number;
  /** Free up: some files are in a Dropbox or OneDrive folder on a Mac ("Remove Download" in Finder). */
  useFinder: boolean;
}

/** `cloud://progress`. */
export interface CloudProgress {
  /** The library opening it belongs to (`LibraryInfo.session`). */
  session?: number;
  action: CloudAction;
  phase: "running" | "done" | "cancelled" | "error";
  filesTotal: number;
  filesDone: number;
  bytesTotal: number;
  bytesDone: number;
  /** Items whose files aren't finished yet. */
  waiting: string[];
  /** Download: the item whose file is arriving, and how far (0..1). */
  current: { uid: string; fraction: number } | null;
  /** Terminal event: files the system refused (and the first few paths). */
  failed: number;
  failedPaths: string[];
  /** Terminal event: files the cloud app hasn't got to yet (it may still). */
  notFinished: number;
  error?: string;
}

// ---- Tags (tag groups = "facets" internally; the UI says "tags" and uses the group's label) ----

/**
 * Where a tag came from: "comicinfo" | "opf" | "pdfinfo" | "filename" (read from the file itself, applied
 * automatically) | "provider:<id>" (a look-up, e.g. "provider:comicvine") | "user" (added by you).
 */
export type TagSource = string;

export interface ItemTag {
  /** Tag value id (an ontology node). */
  id: number;
  /** Tag group id, e.g. "genre", "writer". */
  facet: string;
  name: string;
  source: TagSource;
}

/** A tag group (Settings › Tags, the About section). */
export interface Facet {
  id: string;
  label: string;
  /** Distinct tag values in use. */
  values: number;
  /** Items with at least one tag of the group. */
  items: number;
  /** Used as a folder level (Settings › Folder structure). */
  folderLevel: boolean;
  /** Computed, not editable (Decade, from the release year). */
  derived: boolean;
}

/** A tag value of one group, with the number of items that have it. */
export interface TagValue {
  id: number;
  name: string;
  count: number;
}

/** An additional folder of the library (Settings › General); paths in it start with `name:`. */
export interface LibraryFolder {
  name: string;
  /** Where it is on this computer; null when it was never located here. */
  path: string | null;
  /** Where it was when it was added (maybe on another computer). */
  hint: string;
  /** It is there now. */
  available: boolean;
  /** Items with a file in it. */
  items: number;
}

/** A folder of the library on disk that holds items (directly or in subfolders). */
export interface FolderInfo {
  /** "/"-separated from the library folder ("D&D/5e"). */
  path: string;
  /** Items with a file under it. */
  items: number;
}

/** A tag the selected items have, and on how many of them. */
export interface SelectionTag {
  id: number;
  facet: string;
  name: string;
  count: number;
}

/** "Tag by subfolder": what one subfolder would be tagged with. */
export interface SubfolderTag {
  folder: string;
  /** An existing value or known spelling the folder's name matches, else the name itself. */
  value: string;
  /** Whether the library or its preset already knows `value`. */
  known: boolean;
  items: number;
}

/** One folder and the value its items get. */
export interface FolderTag {
  folder: string;
  value: string;
}

/** What tagging many items did. */
export interface BulkTagReport {
  /** Items that now have a tag they didn't have. */
  tagged: number;
  /** Items covered. */
  items: number;
  /** Folder rules added. */
  rules: number;
}

/** A folder rule: everything under `folder` has the tag, files added later too. */
export interface TagRule {
  id: number;
  folder: string;
  facet: string;
  /** The tag value's id and name. */
  node: number;
  value: string;
  /** Items under the folder now. */
  items: number;
}

/** "Browse by": one tag group with its values for the current list and filters. */
export interface FacetCounts {
  id: string;
  label: string;
  /** Distinct values with items here (may be more than `values` holds). */
  total: number;
  /** Most items first. */
  values: FacetValue[];
}

export interface FacetValue {
  /** Filter key: "t:<tag id>" for a tag, "d:<decade>" for a decade ("d:1990"), "f:<type>" for a file type ("f:PDF"). */
  key: string;
  /** "Horror", "1990s". */
  name: string;
  count: number;
}

export type SmartList = "all" | "recent" | "review" | "unsorted" | "matched" | "duplicates" | "missing";

export type ItemSort = "title" | "added" | "size" | "year" | "aired";

export interface ItemQuery {
  list?: SmartList;
  /** Restrict to a place in the tree (items with every one of these values; a tree row's `path`) or a free tag. */
  place?: number[];
  search?: string;
  /**
   * Tag filters (`FacetValue.key`s, "t:12" / "d:1990" / "f:PDF" / "s:read"): values of one group are ORed, groups are ANDed.
   */
  tags?: string[];
  /** Item types left out (the library's hidden types, unless shown). */
  hideTypes?: string[];
  /** Only items with a file under this folder of the library ("D&D/5e"). */
  folder?: string;
  /** The episodes of a show (`Show.key`), in order unless `sort` is given. */
  show?: string;
  sort?: ItemSort;
  /** The other way round (titles Z–A, the others smallest or oldest first). */
  reverse?: boolean;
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
  /** Items placed by themselves, because the match was sure. */
  matched: number;
  missing: number;
  /** Items with a PDF or EPUB: "Inside files" can search them. */
  searchable: number;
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
  /**
   * The tree row's place: its values from the root down, this node last. A value can sit under several
   * parents (one "Annual" series under Marvel and DC), so a row is keyed by its path, not its id.
   */
  path: number[];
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
  /** Complete and sure (the core's verdict): what "looks right" and what "Accept all" takes. */
  confident: boolean;
  /** The first required level without a place ("publisher"), or null when the place is complete. */
  missing: string | null;
  signals: Signal[];
  /** Original file name of the main file. */
  fileName: string;
  /** Extracted values that matched nothing known; a correction may teach them ("Always file … under …"). */
  teach: { level: string; value: string }[];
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

/** A file analysis added to a decided item ("added", can be undone) or offers to an item grouped by hand ("offered"). */
export interface AttachmentProposal {
  hash: string;
  path: string;
  state: "added" | "offered";
  role: string;
  itemUid: string;
  itemTitle: string;
  /** For an offered file: the item it belongs to meanwhile. */
  fileItemUid: string | null;
}

export interface Proposals {
  items: ItemProposal[];
  nodes: NodeProposal[];
  /** Late files of decided items. */
  attachments: AttachmentProposal[];
}

export interface PlanMove {
  itemUid: string;
  title: string;
  from: string;
  to: string;
  size: number;
}

/** Moves into one destination folder. */
export interface PlanGroup {
  /** Relative folder ("" = the library folder itself). */
  folder: string;
  /** The folder will be created. */
  new: boolean;
  moves: PlanMove[];
}

/** Files that can't move because of a name clash; their items are left out. */
export interface PlanCollision {
  target: string;
  titles: string[];
  /** Plain words. */
  reason: string;
}

/** A file that stays where it is. */
export interface PlanLeft {
  itemUid: string;
  title: string;
  path: string | null;
  /** Plain words (empty for extra copies). */
  reason: string;
}

export interface PlanPreview {
  id: string;
  mode: "move" | "catalog-only";
  /** Sorted by folder. */
  groups: PlanGroup[];
  moveCount: number;
  bytes: number;
  newFolders: number;
  /** Items organizing would file (moved, or already in place and marked done). */
  ready: number;
  collisions: PlanCollision[];
  /** Extra copies of files that are organized; they stay where they are. */
  duplicates: PlanLeft[];
  /** Items left out (missing, not downloaded, not enough details). */
  skipped: PlanLeft[];
}

export interface PlanProgress {
  /** The library opening it belongs to (`LibraryInfo.session`). */
  session?: number;
  /** Plan id, or the history id when undoing / finishing / putting back. */
  planId: string;
  done: number;
  total: number;
  current: string | null;
  phase: "applying" | "undoing" | "resuming" | "rolling-back" | "done" | "cancelled" | "error";
  error?: string;
}

export interface HistoryEntry {
  id: string;
  /** ISO 8601 */
  appliedAt: string;
  moves: number;
  failed: number;
  items: number;
  /** partial = some files couldn't be moved; interrupted = stopped half-way (finish or put back). */
  status: "applied" | "partial" | "undone" | "interrupted";
  /** For "interrupted": what was interrupted. */
  interrupted: "organize" | "undo" | null;
  catalogOnly: boolean;
  /** Plain words, e.g. "Moved 132 files into 14 folders". */
  summary: string;
}

/** Why a file in a left-behind folder doesn't matter; "other": it may. */
export type LeftoverKind = "system" | "copy" | "clutter" | "other";

/** A folder Organize left behind. */
export interface LeftoverFolder {
  path: string;
  /** The most doubtful of its files; null without files. */
  kind: LeftoverKind | null;
  bytes: number;
  files: LeftoverFile[];
}

export interface LeftoverFile {
  /** Below the folder. */
  path: string;
  size: number;
  kind: LeftoverKind;
  /** Why it can't be thrown away here: an item's own file, only in the cloud, or a link. */
  bound: "item" | "online" | "link" | null;
  /** Of a copy: where an identical file stays. */
  copyOf: string | null;
  /** Of a download note: the same for the same content. */
  same: string | null;
}

/** What a left-behind file looks like. */
export type LeftoverPreview = { kind: "text"; text: string; cut: boolean } | { kind: "image"; url: string } | { kind: "none" };

export interface Leftovers {
  /** Can be cleaned up. */
  folders: LeftoverFolder[];
  /** Hold something else: they stay, but single files can go. */
  kept: LeftoverFolder[];
}

export interface LeftoversReport {
  folders: number;
  /** Files picked one by one. */
  files: number;
  bytes: number;
  /** Stopped before the end. */
  stopped: boolean;
  skipped: { path: string; message: string }[];
}

/** What an organize, undo, finish or put-back did. */
export interface FilingResult {
  entry: HistoryEntry;
  moved: number;
  restored: number;
  failed: { path: string; message: string }[];
  /** Stopped early: the run is "interrupted" and can be finished or put back. */
  cancelled: boolean;
}

export interface ScanProgress {
  /** The app started it by itself, because files changed. */
  auto?: boolean;
  phase: "walking" | "hashing" | "analyzing" | "done" | "cancelled" | "error";
  /** The library opening the scan belongs to (`LibraryInfo.session`). */
  session?: number;
  done: number;
  total: number;
  currentPath: string | null;
  newItems: number;
  needsReview: number;
  /** Finer stage while "analyzing": "finishing" | "extracting" | "grouping" | "resolving" | "writing". */
  step?: string;
  error?: string;
  /** On "done": files that couldn't be read (skipped). */
  unreadable?: number;
  /** On "done": the first few of those paths. */
  unreadablePaths?: string[];
  /** On "done": files whose details couldn't be read. */
  detailsUnreadable?: number;
  /** On "done": the first of those files (up to 50), each with what went wrong. */
  detailsUnreadablePaths?: { path: string; reason: string }[];
  /** On "done": files that changed while they were being looked at; scan again to include them. */
  changedSinceScan?: number;
  /** On "done": known files not found by this scan. */
  vanished?: number;
  /** On "done": most of the library vanished at once (drive not connected?), so nothing was marked missing. */
  suspiciousVanish?: boolean;
  /** On "done": known files the skip rules now leave out. */
  excluded?: number;
  /** On "done": empty files that were left out. */
  skippedEmpty?: number;
  /** On "done": additional folders that aren't there now (names); their files were left as they were. */
  unavailableFolders?: string[];
  /** On "done": files an interrupted organize left under a temporary name (library paths). */
  parked?: string[];
  /** On "done": online-only cloud files that were never read (they show as greyed items). */
  onlineOnly?: number;
  /** On "done": the first 50 of those paths. */
  onlineOnlyPaths?: string[];
}

export interface LibrarySettings {
  name: string;
  kind: string;
  /** Folder levels, outermost first, including tag groups used as levels. */
  levels: string[];
  /** The levels that are tag groups (facet ids); must be part of `levels`. */
  tagLevels: string[];
  template: string;
  fallback: string;
  /** Item types, in order, and the hidden ones. */
  types: string[];
  hiddenTypes: string[];
  /** `catalog-only`: files stay where they are (see `LibraryInfo.organize`). */
  filingMode: "move" | "catalog-only";
  ignore: string[];
  /** Folders left as they are: their items get no place and never move (status `kept`). */
  /** Scan by itself when files change while the library is open. */
  watch: boolean;
  keptFolders: string[];
}

/** `items_forget_missing`: what "Remove from library" removed. */
export interface ForgetReport {
  /** Items deleted because none of their files is left. */
  items: number;
  /** Missing files forgotten. */
  files: number;
}

// ---- Look-ups (tag providers) ----------------------------------------------------------

/** A look-up defined in the library (`[providers.<id>]` in library.toml), with this computer's permission. */
export interface Lookup {
  id: string;
  kind: "openlibrary" | "metron" | "comicvine" | "tmdb" | "llm" | "command" | "invalid";
  /** In sentences: "Open Library", "Metron", "Your AI model", "Your script “tag”". */
  name: string;
  /** The row's heading: "Comic details from Metron", "Book details from Open Library" (else the name). */
  title: string;
  status: "not-allowed" | "allowed" | "changed" | "problem";
  /** Why it can't be used (status "problem"). */
  problem: string | null;
  /** One sentence: what runs, or where data goes and what is sent. */
  summary: string;
  /** What each request contains, one line each. */
  sends: string[];
  /** Command look-ups: the command line that runs (in a temporary folder of its own). */
  runs: string | null;
  /** Web look-ups: the address requests go to. */
  address: string | null;
  /** Web look-ups: scheme, host and port. */
  origin: string | null;
  /** Web look-ups with a key or login: the whole address (with its path) it is saved for and only ever sent to. Pass it back when saving or removing one. */
  keyFor: string | null;
  /** The address is on this computer (localhost or a loopback IP address). */
  local: boolean;
  model: string | null;
  /** What it uses from the keychain: an API key (AI models, ComicVine, TMDB) or a login (Metron; an API token works too). */
  credential: "none" | "api-key" | "login";
  /** It only runs once that credential is saved (Metron, ComicVine, TMDB). */
  credentialRequired: boolean;
  /** Metron: the user name saved (never the password). */
  account: string | null;
  /** A key or login is saved in the system keychain (the secret itself is never sent to the UI). */
  hasCredential: boolean;
  enabled: boolean;
  /** Allowed on this computer, enabled, and its login or key is saved: it runs when asked. */
  ready: boolean;
  /** Pass back to `providerAllow`: a definition changed in between is refused. */
  configHash: string;
}

export interface Lookups {
  lookups: Lookup[];
  /** Ask the allowed look-ups after each scan (the library asks for it and this computer turned it on). */
  auto: boolean;
  /** A look-up run is going on: changes wait until it's done. */
  busy: boolean;
}

export type LookupDraft = { kind: "llm"; address: string; model: string; textChars: number } | { kind: "openlibrary" } | { kind: "metron" } | { kind: "comicvine" } | { kind: "tmdb" };

/** Sign-up pages the app can open in the system browser (by name; the shell knows the URLs). */
export type ServicePage = "metron-signup" | "comicvine-api" | "tmdb-api" | "openai-keys" | "claude-keys" | "gemini-keys" | "openrouter-keys";

/** AI services whose models can be listed (by name; the shell knows their addresses). */
export type AiService = "openai" | "claude" | "gemini" | "openrouter" | "ollama" | "lmstudio";

/** A model an AI service offers. */
export interface AiModel {
  id: string;
  /** Its plain name ("Claude Opus 5.6"), when the service gives one. */
  name: string | null;
}

export type LookupScope = { kind: "inbox" } | { kind: "items"; uids: string[] } | { kind: "all" };

export interface LookupResult {
  items: number;
  /** Items a look-up had an answer for (now or from an earlier run). */
  answered: number;
  /** Items with new suggestions. */
  touched: number;
  /** Files that couldn't be checked. */
  failed: number;
  /** Answers reused from earlier. */
  reused: number;
  asked: number;
  /** Online covers downloaded for books without one of their own. */
  covers: number;
  askedLookups: string[];
  notAllowed: string[];
  /** Allowed look-ups that were skipped because their login or key isn't saved. */
  missingCredential: { id: string; lookup: string; credential: "login" | "api-key" }[];
  failures: { lookup: string; path: string; message: string }[];
}

/** Payload of `providers://progress`. */
export interface LookupProgress {
  phase: "asking" | "covers" | "analyzing" | "done" | "cancelled" | "error";
  /** The look-up being asked (its name). */
  lookup: string | null;
  done: number;
  total: number;
  currentPath: string | null;
  /** Started by itself after a scan. */
  automatic: boolean;
  result?: LookupResult;
  error?: string;
}

// ---- Search inside files (docs/indexing.md §2.1, §4.6) ----------------------------------------

/** Payload of `index://progress`: the background reading of the books' text. */
export interface IndexProgress {
  /** The library opening it belongs to (S13). */
  session?: number | null;
  /** `checking`: comparing with the library; `waiting`: another Archivist is indexing this library. */
  phase: "checking" | "reading" | "paused" | "waiting" | "done" | "error";
  /** Pages with text, and that plus the estimated pages still to read ("1,240 of 14,800 pages"). */
  pagesDone: number;
  pagesTotal: number;
  /** Files read in this pass, and to read. */
  filesDone: number;
  filesTotal: number;
  /** The user paused it. */
  paused: boolean;
  /** What it waits for in the app. */
  heldBy: "scan" | "organize" | "lookups" | null;
  /** `done`: files still waiting (online-only, changed since the scan, no PDF helper). */
  waiting: number;
  /** `done`: the PDF helper is missing, so PDFs wait. */
  noRenderer: boolean;
  error: string | null;
}

/** What indexing a library would take. */
export interface IndexEstimate {
  files: number;
  pages: number;
  bytes: number;
  minutes: number;
  /** The figures per page were measured on this computer. */
  measured: boolean;
}

/** Settings › Search inside files, for the open library on this computer. */
export interface IndexOverview {
  enabled: boolean;
  /** The one-time "Also make the text of your books searchable?" prompt is due. */
  prompt: boolean;
  promptDismissed: boolean;
  /** This computer has an index of this library (also while indexing is off: kept). */
  exists: boolean;
  /** This library is a copy of the one at this folder; it has its own index. */
  copyOf: string | null;
  estimate: IndexEstimate;
  pagesDone: number;
  pagesTotal: number;
  filesWaiting: number;
  /** PDFs and eBooks only online, waiting until they are on this computer. */
  onlineOnlyWaiting: number;
  /** Books that look scanned (their text can't be searched yet). */
  looksScanned: number;
  /** Space this library's index takes. */
  bytes: number;
  /** Space all search indexes on this computer take. */
  totalBytes: number;
  noRenderer: boolean;
  paused: boolean;
  /** The running pass, if any. */
  progress: IndexProgress | null;
}

/** One search index on this computer. */
export interface IndexEntry {
  /** Its folder name (what `indexesDelete` takes). */
  folder: string;
  name: string | null;
  root: string | null;
  /** The library's folder is still there. */
  rootExists: boolean;
  enabled: boolean;
  bytes: number;
  lastOpened: string | null;
  /** It belongs to the open library. */
  current: boolean;
}

export interface IndexList {
  totalBytes: number;
  indexes: IndexEntry[];
}

export interface IndexDeleted {
  deleted: number;
  bytes: number;
  /** Indexes in use right now, left alone. */
  busy: number;
}

/** Another item, named: a product or one of its parts. */
export interface ItemLink {
  uid: string;
  title: string;
  /** Its item type ("Map"), if it has one. */
  itemType: string | null;
}

// ---- The assistant (an MCP client such as Claude; design §7.5) ---------------------------

export interface AssistantProgress {
  /** Items with files on disk. */
  items: number;
  /** Of them, described by the assistant. */
  done: number;
  /** Answers waiting to be applied. */
  queued: number;
}

/** Settings › Assistant. */
export interface AssistantStatus {
  /** This computer lets the assistant read the library's files. */
  allowed: boolean;
  progress: AssistantProgress;
  /** The executable an MCP client starts, and its arguments (`mcp`: one server for every library). */
  command: string;
  args: string[];
}

export type McpClientId = "claude-desktop" | "claude-code" | "codex" | "cursor" | "vs-code";

/** An app that can start Archivist's MCP server (Settings › Assistant). */
export interface McpClient {
  id: McpClientId;
  name: string;
  /** It looks installed on this computer. */
  found: boolean;
  /** `outdated`: it starts something else (an older set-up for one library, or the app moved). */
  connection: "no" | "yes" | "outdated";
  /** What to do after adding it. */
  then: string;
}

/** What setting an app up did. */
export interface ClientConnected {
  message: string;
  clients: McpClient[];
}

/** `assistant://imported`: the assistant's answers were applied to the open library. */
export interface AssistantImported {
  session: number;
  applied: number;
  failed: string[];
}
