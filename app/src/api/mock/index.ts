// In-memory backend used when the UI runs outside Tauri (npm run dev in a browser).
import { itemFormats, withFormat } from "./formats";
import type { Backend, Unlisten } from "../backend";
import type {
  CloudAction,
  CloudProgress,
  CloudScope,
  Facet,
  FilingResult,
  HistoryEntry,
  Item,
  ItemCloud,
  McpClient,
  ItemProposal,
  ItemQuery,
  ItemSummary,
  Leftovers,
  LeftoversReport,
  LibraryInfo,
  LibrarySettings,
  Lookup,
  LookupProgress,
  LookupResult,
  LookupScope,
  Lookups,
  NodeProposal,
  NodeRef,
  OntologyNode,
  LibraryWarning,
  PlanCollision,
  PlanGroup,
  PlanLeft,
  PlanMove,
  PlanPreview,
  PlanProgress,
  PresetInfo,
  ContentAt,
  FileEntry,
  ReaderBook,
  ReadingStatus,
  ReadingTarget,
  Show,
  CoverChoice,
  ItemCover,
  RecentLibrary,
  ScanProgress,
  ThumbReady,
} from "../types";
import { isVideo } from "../../lib/format";
import { coverArt } from "./covers";
import { createIndexMock } from "./indexing";
import { demoComicPage, demoEpubFiles, demoPdfFind, demoPdfFindPages, demoPdfOutline, demoPdfPage, kindOf } from "./reader";
import { epubLoader } from "../epub";
import { buildBooks, buildComics, buildMovies, buildTtrpg, buildTv, emptyLibrary, fakeHash, markFreshNodes, rng, type MItem, type MLibrary, type MNode } from "./data";
import { applied, decorate, DECADE, facetCounts, itemDecade, matchesTags } from "./tags";
import { mockSearchInside } from "./search";

/** Series read right to left (by series node, else item). */
const rtlSeries = new Set<number | string>();

/** Numbers library openings, like the shell (S13). */
let nextSession = 1;
const delay = (ms = 140) => new Promise((r) => setTimeout(r, ms + Math.random() * 80));

const PRESETS: PresetInfo[] = [
  { id: "comics", label: "Comics", description: "Publisher › Series › Volume" },
  { id: "ttrpg", label: "Tabletop RPGs", description: "Game system › Edition › Category › Product › Files" },
  { id: "books", label: "Books", description: "Author › Series › Book" },
  { id: "movies", label: "Movies", description: "Movie › Files" },
  { id: "tv", label: "TV shows", description: "Show › Season › Episode" },
  { id: "custom", label: "Custom", description: "Define your own hierarchy" },
];
const PRESET_SCHEMA: Record<string, { levels: string[]; template: string }> = {
  comics: { levels: ["publisher", "series"], template: "{publisher}/{series}/{series} v{volume:02}{ #issue:03?}{ - subtitle?}.{ext}" },
  ttrpg: { levels: ["system", "edition", "category", "product"], template: "{system}/{edition}/{category}/{product}/{file}" },
  books: { levels: ["author", "series"], template: "{author}/{series?}/{title}.{ext}" },
  movies: { levels: ["movie"], template: "{movie}/{movie}{ - cut?}{ - quality?}{ - part?}.{ext}" },
  tv: { levels: ["show", "season"], template: "{show}/{season}/{show} - {code}{ - episode_title?}{ - quality?}.{ext}" },
  custom: { levels: ["category"], template: "{category}/{file}" },
};
/** The item types of each preset (`[types]`), like the presets in the repo. */
const PRESET_TYPES: Record<string, string[]> = {
  ttrpg: ["Core rules", "Supplement", "Setting", "Adventure", "Bestiary", "Monster", "Character option", "Map", "Token", "Handout", "Character sheet", "GM screen", "GM advice", "Magazine", "Art", "Audio", "3D model", "Other"],
  books: ["Novel", "Short stories", "Nonfiction", "Reference", "Comic", "Magazine", "Other"],
};
const VIDEO_EXTENSIONS = ["mkv", "mp4", "m4v", "webm", "mov", "avi", "wmv", "mpg", "ts"];
const BOOK_EXTENSIONS = ["pdf", "epub", "mobi", "azw3"];
const EXTENSIONS: Record<string, string[]> = {
  comics: ["cbz", "cbr", "cb7", "pdf", "epub"],
  ttrpg: ["pdf", "epub", "zip", "jpg", "png", "webp", "mp3", "stl"],
  books: BOOK_EXTENSIONS,
  movies: VIDEO_EXTENSIONS,
  tv: VIDEO_EXTENSIONS,
};
const typesOf = (kind: string) => ({ extensions: EXTENSIONS[kind] ?? [], types: [...(PRESET_TYPES[kind] ?? [])], hiddenTypes: kind === "ttrpg" ? ["Token"] : [] });

const TYPE_LABELS: Record<string, string> = {
  publisher: "Publisher", series: "Series", system: "Game system", edition: "Edition",
  category: "Category", product: "Product", author: "Author", genre: "Genre",
  movie: "Movie", show: "Show", season: "Season",
};

/**
 * Demo switches for checking flows by hand (`npm run dev`), e.g. `?demo=interrupted,vanish`:
 * - interrupted: opening a library finds an organize that didn't finish
 * - vanish: the next rescan finds most files gone (a drive not connected)
 * - unreadable: the next rescan can’t read a few files, and can’t look inside two others
 * - changes: files change on disk 15 seconds after the app started
 * - away: the drive of the folders added in Settings is unplugged once they were scanned
 * - parked: the next rescan finds a file an interrupted organize left under a temporary name
 * - sync: libraries are in a sync folder (location warning)
 * - cloud: scans report the online-only files they couldn't read (the greyed items with a cloud
 *   badge, which every mock library has a few of): "N files are online-only … Show files", and the
 *   library counts as being in a sync folder, so Details and a selection also offer "Free up space".
 *   Downloads and freeing up run with simulated progress (about a second per file).
 * - lowspace: little free space on the library's drive (the download confirmation says so)
 * - elsewhere: opening a library finds it open on another computer ("Open anyway")
 * - damaged: opening a library finds its catalog damaged ("Restore the latest backup")
 * - missing: opening a library finds its records missing (backup, or "Start new, empty records")
 * - strays: History mentions a copy of an organize record under another name
 * - update: a newer version is available ("Restart to update"; the daily check runs 8 s after start)
 * - lookups: the library defines look-ups, so "Ask …" and Settings › Look-ups can be tried. A comics
 *   library lists Metron (allowed, but its login isn't saved: a run skips it) and ComicVine (allowed,
 *   key saved); other libraries Open Library (not allowed yet), a local AI model (allowed) and a
 *   script (changed since it was allowed). Without it, comics libraries list Metron and ComicVine,
 *   neither allowed, like a new library.
 * - searchoff: "Inside files" says search inside files is off (with the way to Settings)
 * - indexing: "Inside files" results come with "Still reading the text of your books"
 * - slowsearch: "Inside files" takes a moment to answer
 * - catalog: the files of opened libraries stay where they are, like a new library's: sure
 *   matches are made by themselves and nothing offers to move files; Settings › General changes it
 *   Without them, every PDF has made-up rulebook text (try "grapple", "dragon lair", the typo
 *   "grappel", or "xyz" for nothing found), and one PDF went online-only after it was indexed.
 */
const NOTE = { size: 900, kind: "clutter", bound: null, copyOf: null, same: "read-me" } as const;
/** Folders Organize left behind. */
const leftovers: Leftovers = {
  folders: [
    { path: "Downloads/Empty", kind: null, bytes: 0, files: [] },
    {
      path: "Downloads/Heat (1995) [1080p]",
      kind: "copy",
      bytes: 53_200,
      files: [{ path: "www.example.com.png", size: 53_200, kind: "copy", bound: null, copyOf: "Movies/Heat (1995)/www.example.com.png", same: null }],
    },
    { path: "Downloads/Alien.1979", kind: "system", bytes: 8_192, files: [{ path: "Thumbs.db", size: 8_192, kind: "system", bound: null, copyOf: null, same: null }] },
    ...Array.from({ length: 40 }, (_, i) => ({
      path: `Downloads/Film ${i + 1} (2021) [2160p]`,
      kind: "clutter" as const,
      bytes: i % 8 ? 900 : 1_250,
      files: [
        { path: "Read me.txt", ...NOTE },
        ...(i % 8 ? [] : [{ path: "Release notes.txt", ...NOTE, size: 350, same: "release" }]),
      ],
    })),
  ],
  kept: [
    {
      path: "Downloads/Arrival (2016)",
      kind: "other",
      bytes: 995_000_900,
      files: [
        { path: "Arrival.2016.mkv", size: 900_000_000, kind: "other", bound: "item", copyOf: null, same: null },
        { path: "Read me.txt", ...NOTE, same: null },
        { path: "Soundtrack.m4a", size: 95_000_000, kind: "other", bound: null, copyOf: null, same: null },
      ],
    },
  ],
};
const leftoverListeners = new Set<(p: { done: number; total: number }) => void>();

const DEMO = new Set(
  (typeof location !== "undefined" ? new URLSearchParams(location.search).get("demo") ?? "" : "")
    .split(",")
    .map((x) => x.trim())
    .filter(Boolean),
);

/** Libraries whose files the assistant may read (Settings › Assistant). */
// Settings › Assistant: Claude Desktop is set up for one library (the old way), Claude Code is
// there, the rest aren't installed.
const mcpClients: McpClient[] = [
  { id: "claude-desktop", name: "Claude Desktop", found: true, connection: "outdated", then: "Quit and reopen Claude Desktop to use it." },
  { id: "claude-code", name: "Claude Code", found: true, connection: "no", then: "Start a new Claude Code session to use it." },
  { id: "codex", name: "Codex", found: false, connection: "no", then: "Start a new Codex session to use it." },
  { id: "cursor", name: "Cursor", found: false, connection: "no", then: "Cursor picks it up in Settings › MCP." },
  { id: "vs-code", name: "VS Code", found: false, connection: "no", then: "Start it from the MCP servers list in VS Code." },
];
const assistantAllowed = new Set<string>();

const recent: RecentLibrary[] = [
  { root: "D:\\Libraries\\Comics", name: "My Comics", kind: "comics", openedAt: new Date(Date.now() - 36e5 * 3).toISOString(), itemCount: 2003, available: true },
  { root: "D:\\Libraries\\Tabletop RPGs", name: "Tabletop RPGs", kind: "ttrpg", openedAt: new Date(Date.now() - 864e5 * 2).toISOString(), itemCount: 112, available: true },
  { root: "D:\\Libraries\\Movies", name: "Movies", kind: "movies", openedAt: new Date(Date.now() - 864e5 * 3).toISOString(), itemCount: 18, available: true },
  { root: "D:\\Libraries\\TV", name: "TV shows", kind: "tv", openedAt: new Date(Date.now() - 864e5 * 4).toISOString(), itemCount: 21, available: true },
  { root: "D:\\Libraries\\Books", name: "Books", kind: "books", openedAt: new Date(Date.now() - 864e5 * 5).toISOString(), itemCount: 24, available: true },
  { root: "E:\\Old drive\\Manga", name: "Manga", kind: "comics", openedAt: new Date(Date.now() - 864e5 * 20).toISOString(), itemCount: 640, available: false },
];

function warningsFor(root: string): LibraryWarning[] {
  const out: LibraryWarning[] = [];
  if (DEMO.has("sync") || /dropbox|onedrive|icloud/i.test(root)) out.push({ kind: "sync-folder" });
  else if (root.startsWith("\\\\")) out.push({ kind: "network-share" });
  if (DEMO.has("took-over")) out.push({ kind: "took-over", host: "STUDIO-PC", since: Math.floor(Date.now() / 1000) - 3600 * 5 });
  return out;
}

const backupsFor = () => [
  { id: "20261121-081500-412", createdAt: new Date(Date.now() - 36e5 * 3).toISOString(), size: 18_350_080 },
  { id: "20261119-190210-398", createdAt: new Date(Date.now() - 864e5 * 2).toISOString(), size: 18_120_704 },
];

/** A mock filing journal. */
interface MJournal {
  entry: HistoryEntry;
  moves: { uid: string; hash: string; from: string; to: string; done: boolean }[];
  /** Status of each item before. */
  prev: Record<string, MItem["status"]>;
}

interface Session {
  info: LibraryInfo;
  lib: MLibrary;
  settings: LibrarySettings;
  journals: MJournal[];
  plan: PlanPreview | null;
  /** Additional folders (Settings › General). */
  folders?: { name: string; path: string; available: boolean }[];
}
let session: Session | null = null;
let scanTimer: ReturnType<typeof setInterval> | null = null;
let scanAuto = false;
let lastScan: ScanProgress | null = null;
let filingCancel = false;
let filing = false;
const scanListeners = new Set<(p: ScanProgress) => void>();
const planListeners = new Set<(p: PlanProgress) => void>();
const thumbListeners = new Set<(items: ThumbReady[]) => void>();

// ---------------------------------------------------------------- covers
// Like the app: covers already rendered are part of the item rows; the rest are rendered in the
// background after a scan and announced in batches (`thumbs://ready`).

/** uid → cover URL, for this session's library. */
let covers = new Map<string, string>();
let thumbTimer: ReturnType<typeof setInterval> | null = null;

/** About one in eight files has no cover the app can read (a text-only PDF, an odd archive). */
const hasCover = (uid: string) => [...uid].reduce((a, c) => a + c.charCodeAt(0), 0) % 8 !== 0;
/** Online-only files were never read: no cover can be made. */
const coverable = (it: MItem) => !it.onlineOnly && hasCover(it.uid);

function artFor(lib: MLibrary, it: MItem) {
  const series = it.fields.series ?? ancestors(lib, it.place.length ? it.place : (it.proposal?.place ?? [])).pop()?.name ?? it.title;
  return coverArt(it.title, series, lib.kind);
}

// Online covers (Open Library, by ISBN): only for files without a cover of their own, fetched
// during a look-up run; the user can switch per item.
/** uid → online cover URL. */
let onlineCovers = new Map<string, string>();
/** uid → the user's choice (absent: auto). */
let coverChoices = new Map<string, CoverChoice>();

function onlineArtFor(lib: MLibrary, it: MItem) {
  // A different printing than the file would have: another hue, same title.
  return coverArt(it.title, `${it.title} (edition)`, lib.kind);
}

/** The cover an item shows, like `Thumbs::cover` in the core. */
function shownCover(it: MItem): { url: string; kind: "file" | "online" } | null {
  const file = covers.get(it.uid);
  const online = onlineCovers.get(it.uid);
  const choice = coverChoices.get(it.uid) ?? "auto";
  const f = file ? { url: file, kind: "file" as const } : null;
  const o = online ? { url: online, kind: "online" as const } : null;
  return choice === "file" ? f : choice === "online" ? (o ?? f) : (f ?? o);
}

function coverStatus(it: MItem): ItemCover | null {
  if (it.onlineOnly || it.missing) return null;
  return { file: covers.has(it.uid), online: onlineCovers.has(it.uid), choice: coverChoices.get(it.uid) ?? "auto", shown: shownCover(it)?.kind ?? null };
}

function stopThumbs() {
  if (thumbTimer) clearInterval(thumbTimer);
  thumbTimer = null;
}

/** Render the missing covers in the background, a batch at a time. */
function generateThumbs() {
  stopThumbs();
  const s = session;
  if (!s) return;
  const todo = s.lib.items.filter((it) => !covers.has(it.uid) && coverable(it));
  thumbTimer = setInterval(() => {
    if (session !== s) return stopThumbs();
    const batch = todo.splice(0, 36).map((it) => {
      const url = artFor(s.lib, it);
      covers.set(it.uid, url);
      return { uid: it.uid, thumb: url, thumbLarge: url };
    });
    if (batch.length) emit(thumbListeners, batch);
    if (!todo.length) stopThumbs();
  }, 260);
}

function need(): Session {
  if (!session) throw new Error("No library is open");
  return session;
}

/** Like the real backend: review changes wait until scanning and sorting finish. */
function needIdle(): Session {
  const s = need();
  if (scanTimer) throw new Error("Archivist is still sorting your files. You can make changes as soon as it's done.");
  if (lookupTimer) throw new Error(LOOKING_UP);
  if (filing) throw new Error("Archivist is organizing your files right now. Please wait until it's finished.");
  return s;
}

// ---- Look-ups (tag providers) ----------------------------------------------------------

const LOOKING_UP = "Archivist is checking your items with a look-up. You can do this as soon as it's done.";

/** Like the app: look-up settings need no library lock, only no look-up run going on. */
function needNoLookupRun(): Session {
  const s = need();
  if (lookupTimer) throw new Error(LOOKING_UP);
  return s;
}
let lookups: Lookup[] = [];
let lookupAuto = false;
let lookupTimer: ReturnType<typeof setInterval> | null = null;
let lastLookup: LookupProgress | null = null;
let lookupCancel: (() => void) | null = null;
/** Origins with a saved key or login: Metron's user name, if any (secrets are never kept, like the keychain). */
const savedKeys = new Map<string, string | null>();
const lookupListeners = new Set<(p: LookupProgress) => void>();
const hash = () => `b3:${Math.random().toString(16).slice(2).padEnd(16, "0")}`;
/** Like the app: the host must *be* localhost or a loopback address (127.0.0.1.example.com is not). */
const isLocal = (origin: string) => {
  const host = new URL(origin).hostname.replace(/^\[|\]$/g, "").toLowerCase();
  return host === "localhost" || host === "::1" || /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host);
};
const thousands = (n: number) => n.toLocaleString("en-US");

const COMIC_ADDRESS = { metron: "https://metron.cloud", comicvine: "https://comicvine.gamespot.com", tmdb: "https://api.themoviedb.org" } as const;

const TMDB_SENDS = "The title and year of a movie, or the show, season and episode number (for videos without a poster of their own, the poster is downloaded from TMDB)";

function makeLookup(id: string, kind: Lookup["kind"], opts: { address?: string; model?: string; textChars?: number; runs?: string; status?: Lookup["status"] }): Lookup {
  const status = opts.status ?? "not-allowed";
  const comic = kind === "metron" || kind === "comicvine" || kind === "tmdb";
  const address = comic ? COMIC_ADDRESS[kind] : opts.address;
  const origin = address ? new URL(address).origin : null;
  const local = !!origin && isLocal(origin);
  const credential: Lookup["credential"] = kind === "metron" ? "login" : kind === "comicvine" || kind === "tmdb" || kind === "llm" ? "api-key" : "none";
  // The whole address a key is bound to (origin and path), like the app.
  const keyFor = address && credential !== "none" ? `${origin}${new URL(address).pathname.replace(/\/+$/, "")}` : null;
  const shown = keyFor ?? address ?? origin;
  const place = shown ? `${shown}${local ? " (on this computer)" : shown.startsWith("http://") ? " (not encrypted)" : ""}` : "";
  const text = opts.textChars ? ` and the first ${thousands(opts.textChars)} characters of text` : "";
  const summary =
    kind === "llm"
      ? `Sends file names, folders, details read from the files${text} to ${place}.`
      : kind === "openlibrary"
        ? `Looks up books by their ISBN at ${place}.`
        : comic
          ? "" // depends on whether the login or key is saved, see named()
          : `Runs ${opts.runs} for each file, in a temporary folder of its own.`;
  const common = [
    "The file name",
    "Its file type",
    "What Archivist knows about the file: its folder and file name, details read from it (title, author, series, …) and your own corrections",
    "A fingerprint of the file's content (not the content itself)",
    "The kind of library",
    "The library's folder levels",
    "Names already in this library (for consistent answers)",
  ];
  const sends =
    kind === "llm"
      ? ["The file's path inside the library", ...common, ...(opts.textChars ? [`Up to ${thousands(opts.textChars)} characters of the file's text`] : [])]
      : kind === "openlibrary"
        ? ["The ISBN of books that have one, else their title and author"]
        : comic
          ? [kind === "tmdb" ? TMDB_SENDS : "The series name and the issue (or volume) number"]
          : ["The file's full path on this computer (the command can read the whole file)", ...common];
  return {
    id, kind, name: id, title: id, status, problem: null, summary, sends,
    runs: opts.runs ?? null, address: address ?? null, origin, keyFor, local, model: opts.model ?? null,
    credential,
    credentialRequired: comic, account: null, hasCredential: false, enabled: true,
    ready: status === "allowed", configHash: hash(),
  };
}

/** Names, titles and keychain state like the app's: "Open Library", "Metron", "Your AI model", "Your script “tagger”". */
function named(list: Lookup[]): Lookup[] {
  const models = list.filter((l) => l.kind === "llm").length;
  return list.map((l) => {
    const name =
      l.kind === "openlibrary"
        ? "Open Library"
        : l.kind === "metron"
          ? "Metron"
          : l.kind === "comicvine"
            ? "ComicVine"
            : l.kind === "tmdb"
            ? "TMDB"
            : l.kind === "llm"
              ? models <= 1
                ? "Your AI model"
                : `AI model “${l.model ?? l.id}”`
              : `Your script “${l.id}”`;
    const hasCredential = !!l.keyFor && savedKeys.has(l.keyFor);
    const comic = l.kind === "metron" || l.kind === "comicvine" || l.kind === "tmdb";
    const what = l.kind === "metron" ? "Metron login" : `${name} API key`;
    const sent = l.kind === "tmdb" ? TMDB_SENDS.replace(/^T/, "t") : "the series name and the issue (or volume) number";
    return {
      ...l,
      name,
      title: l.kind === "openlibrary" ? `Book details from ${name}` : l.kind === "tmdb" ? `Movie and TV details from ${name}` : comic ? `Comic details from ${name}` : name,
      hasCredential,
      account: l.kind === "metron" && l.keyFor ? (savedKeys.get(l.keyFor) ?? null) : null,
      summary: comic ? `Sends ${sent} to ${l.origin?.replace(/^https?:\/\//, "")} (${hasCredential ? "with" : "needs"} your ${what}).` : l.summary,
      ready: l.status === "allowed" && l.enabled && (!l.credentialRequired || hasCredential),
    };
  });
}

function seedLookups(kind: string) {
  lookupAuto = false;
  if (kind === "comics") {
    // New comics libraries list both; the demo has ComicVine ready and Metron waiting for a login.
    const demo = DEMO.has("lookups");
    savedKeys.clear();
    if (demo) savedKeys.set(COMIC_ADDRESS.comicvine, null);
    lookups = named([makeLookup("metron", "metron", { status: demo ? "allowed" : undefined }), makeLookup("comicvine", "comicvine", { status: demo ? "allowed" : undefined })]);
    return;
  }
  if (kind === "movies" || kind === "tv") {
    savedKeys.clear();
    lookups = named([makeLookup("tmdb", "tmdb", {})]);
    return;
  }
  lookups = DEMO.has("lookups")
    ? named([
        makeLookup("openlibrary", "openlibrary", { address: "https://openlibrary.org" }),
        makeLookup("ai-model", "llm", { address: "http://localhost:11434/v1", model: "qwen2.5:14b", textChars: 4000, status: "allowed" }),
        makeLookup("tagger", "command", { runs: "python tools/tag.py", status: "changed" }),
      ])
    : [];
}

function lookupList(): Lookups {
  return { lookups: named(lookups).map((l) => ({ ...l })), auto: lookupAuto, busy: !!lookupTimer };
}

function findLookup(id: string): Lookup {
  const l = lookups.find((x) => x.id === id);
  if (!l) throw new Error("That look-up isn't in this library any more. Try refreshing.");
  return l;
}

function emitLookup(p: LookupProgress) {
  lastLookup = ["done", "cancelled", "error"].includes(p.phase) ? null : p;
  emit(lookupListeners, p);
}

/** A simulated look-up run: asks each allowed look-up about the items, then sorts again. */
function startLookups(scope: LookupScope, automatic: boolean) {
  const s = need();
  if (filing) throw new Error("Archivist is organizing your files right now. Please wait until it's finished.");
  if (scanTimer) throw new Error("Archivist is still looking through your files. You can ask as soon as it's done.");
  if (lookupTimer) return;
  // Models last, and only about what the others don’t know.
  const ready = named(lookups).filter((l) => l.ready).sort((a, b) => Number(a.kind === "llm") - Number(b.kind === "llm"));
  if (!ready.length) {
    if (named(lookups).some((l) => l.status === "allowed" && l.enabled))
      throw new Error("The allowed look-ups still need your login or API key. You can add it in Settings › Look-ups.");
    throw new Error("No look-up is allowed on this computer yet. You can allow one in Settings › Look-ups.");
  }
  const targets =
    (scope.kind === "all" ? s.lib.items : scope.kind === "items" ? s.lib.items.filter((i) => scope.uids.includes(i.uid)) : s.lib.items.filter((i) => i.status === "inbox" || i.status === "proposed"))
      // Like the core: online-only files were never read, so there is nothing to ask about.
      .filter((i) => !i.onlineOnly);
  const total = targets.length;
  const places = s.lib.items.filter((i) => i.place.length && i.status === "filed").map((i) => i.place);
  const r = rng(total * 7 + 3);
  let step = 0;
  const per = Math.max(1, Math.ceil(total / 30));
  const ticks = ready.length * Math.ceil(total / per);
  const result: LookupResult = { items: total, answered: 0, touched: 0, failed: 0, reused: 0, asked: 0, covers: 0, askedLookups: ready.map((l) => l.name),
    notAllowed: named(lookups).filter((l) => l.enabled && l.status !== "allowed").map((l) => l.name),
    missingCredential: named(lookups)
      .filter((l) => l.enabled && l.status === "allowed" && !l.ready)
      .map((l) => ({ id: l.id, lookup: l.name, credential: l.credential === "login" ? ("login" as const) : ("api-key" as const) })),
    failures: [] };
  const answered = new Set<string>();
  const finish = (phase: "done" | "cancelled") => {
    result.answered = answered.size;
    clearInterval(lookupTimer!);
    lookupTimer = null;
    lookupCancel = null;
    emitLookup({ phase, lookup: null, done: total, total, currentPath: null, automatic, result });
  };
  lookupCancel = () => finish("cancelled");
  emitLookup({ phase: "asking", lookup: ready[0].name, done: 0, total, currentPath: null, automatic });
  lookupTimer = setInterval(() => {
    if (step < ticks) {
      const lookup = ready[Math.floor(step / Math.ceil(total / per))];
      const from = (step % Math.ceil(total / per)) * per;
      const batch = targets.slice(from, from + per);
      // Covers show up while the look-up is still asking.
      const arrived: ThumbReady[] = [];
      for (const it of batch) {
        if (lookup.kind === "llm" && answered.has(it.uid)) continue;
        result.asked++;
        // A few files can't be checked (e.g. the model took too long).
        if (result.failed < 3 && total > 8 && r.chance(0.08)) {
          result.failed++;
          result.failures.push({ lookup: lookup.name, path: it.files[0]?.path ?? it.title, message: "No answer within 120 seconds" });
          continue;
        }
        // Books without a cover of their own get one from Open Library, films and episodes a poster from TMDB.
        if ((lookup.kind === "openlibrary" || lookup.kind === "tmdb") && !hasCover(it.uid) && !onlineCovers.has(it.uid) && r.chance(0.7)) {
          const url = onlineArtFor(s.lib, it);
          onlineCovers.set(it.uid, url);
          arrived.push({ uid: it.uid, thumb: url, thumbLarge: url });
          result.covers++;
        }
        // Asked before: the answer comes from the cache and changes nothing.
        if (it.signals.some((x) => x.source === `provider:${lookup.id}`)) {
          result.reused++;
          answered.add(it.uid);
          continue;
        }
        if (!r.chance(0.65) || !places.length) continue;
        const place = it.proposal?.place ?? r.pick(places);
        const crumbs = ancestors(s.lib, place);
        const value = crumbs.map((n) => n.name).join(" › ");
        const leafNode = crumbs[crumbs.length - 1];
        const text =
          lookup.kind === "openlibrary"
            ? `Open Library says the ${leafNode.type} is “${leafNode.name}”`
            : lookup.kind === "metron" || lookup.kind === "comicvine" || lookup.kind === "tmdb"
              ? `${lookup.name} says the ${leafNode.type} is “${leafNode.name}”${crumbs.length > 1 ? ` (${crumbs[0].name})` : ""}`
              : `${lookup.name} suggested “${value}”`;
        it.signals = [...it.signals.filter((x) => x.source !== `provider:${lookup.id}`), { source: `provider:${lookup.id}`, key: crumbs[crumbs.length - 1].type, value, confidence: 0.7, text }];
        if (it.status === "inbox") {
          it.status = "proposed";
          it.proposal = { id: s.lib.nextProposalId++, place, confidence: 0.62 + r.next() * 0.15 };
        }
        result.touched++;
        answered.add(it.uid);
      }
      if (arrived.length) emit(thumbListeners, arrived);
      emitLookup({ phase: "asking", lookup: lookup.name, done: Math.min(total, from + per), total, currentPath: batch[batch.length - 1]?.files[0]?.path ?? null, automatic });
    } else if (step < ticks + 6) {
      emitLookup({ phase: "analyzing", lookup: null, done: step - ticks, total: 6, currentPath: null, automatic });
    } else {
      finish("done");
      return;
    }
    step++;
  }, 110);
}

const HIGH_CONFIDENCE = 0.8;

function openSession(info: LibraryInfo, lib: MLibrary) {
  const seeded = lib.items.length > 0;
  decorate(lib);
  stopThumbs();
  // An existing library has most covers cached already.
  covers = new Map(lib.items.filter((it, i) => i % 5 !== 0 && coverable(it)).map((it) => [it.uid, artFor(lib, it)]));
  // Books without a cover of their own that Open Library was asked about before have an online one.
  onlineCovers = new Map(
    lib.items.filter((it, i) => info.kind !== "comics" && !it.onlineOnly && !hasCover(it.uid) && i % 2 === 0).map((it) => [it.uid, onlineArtFor(lib, it)]),
  );
  coverChoices = new Map();
  if (!info.organize) matchSure(lib);
  session = {
    info,
    lib,
    plan: null,
    settings: {
      name: info.name,
      kind: info.kind,
      levels: [...info.levels],
      tagLevels: [...info.tagLevels],
      template: info.template,
      fallback: "_Unsorted/{original_path}",
      types: [...info.types],
      hiddenTypes: [...info.hiddenTypes],
      filingMode: info.organize ? "move" : "catalog-only",
      ignore: ["**/Scans in progress/**", "**/*.part"],
      watch: true,
      keptFolders: [],
    },
    journals: seeded ? seedJournals() : [],
  };
  if (seeded && DEMO.has("interrupted")) session.journals.unshift(interruptedJournal(lib));
  seedLookups(info.kind);
  const r = recent.find((x) => x.root === info.root);
  if (r) r.openedAt = new Date().toISOString();
  else recent.unshift({ root: info.root, name: info.name, kind: info.kind, openedAt: new Date().toISOString(), available: true });
}

/** Items in a folder left as it is wait nowhere (`kept`); others come back (like the core's analysis). */
export function keepFolders(lib: MLibrary, folders: string[]) {
  const keys = folders.map((f) => f.replace(/^\/+|\/+$/g, "").toLowerCase()).filter(Boolean);
  const kept = (path: string) => keys.some((k) => path.toLowerCase() === k || path.toLowerCase().startsWith(`${k}/`));
  for (const it of lib.items) {
    const path = it.files[0]?.path ?? "";
    if ((it.status === "inbox" || it.status === "proposed") && kept(path)) {
      it.status = "kept";
      it.proposal = null;
    } else if (it.status === "kept" && !kept(path)) {
      it.status = "inbox";
    }
  }
}

/** Sure matches get their place by themselves (like the core's analysis; here only for places already in use, in libraries whose files stay). */
function matchSure(lib: MLibrary) {
  for (const it of lib.items) {
    if (it.status !== "proposed" || !it.proposal || it.proposal.confidence < HIGH_CONFIDENCE || it.proposal.place.some((id) => lib.nodes.get(id)?.status !== "confirmed")) continue;
    it.status = "accepted";
    it.place = it.proposal.place;
    it.proposal = null;
    it.matched = true;
  }
}

const hist = (id: string, daysAgo: number, moves: number, folders: number, status: HistoryEntry["status"]): HistoryEntry => ({
  id,
  appliedAt: new Date(Date.now() - 864e5 * daysAgo).toISOString(),
  moves,
  failed: status === "partial" ? 2 : 0,
  items: moves,
  status,
  interrupted: null,
  catalogOnly: false,
  summary: status === "undone" ? `Moved ${moves} files back` : `Moved ${moves} files into ${folders} folders${status === "partial" ? ", 2 failed" : ""}`,
});

function seedJournals(): MJournal[] {
  return [hist("h3", 1, 48, 6, "applied"), hist("h2", 9, 312, 41, "partial"), hist("h1", 30, 1204, 98, "undone")].map((entry) => ({ entry, moves: [], prev: {} }));
}

/** An organize that stopped half-way (the app was closed while files moved). */
function interruptedJournal(lib: MLibrary): MJournal {
  const its = lib.items.filter((i) => i.status === "accepted" || i.status === "filed").slice(0, 6);
  const moves = its.map((it, i) => ({ uid: it.uid, hash: it.files[0].hash, from: `Downloads/${it.files[0].path.split("/").pop()}`, to: it.files[0].path, done: i < 3 }));
  return {
    entry: { ...hist("h4", 0, 3, 2, "interrupted"), interrupted: "organize", items: its.length, summary: "Interrupted after moving 3 files" },
    moves,
    prev: Object.fromEntries(its.map((it) => [it.uid, "accepted" as const])),
  };
}

/** Items of a list / node / search, before tag filters. */
/** Whether an item has a file under `folder` ("" = anywhere). */
function inFolder(it: MItem, folder: string) {
  const f = folder.replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
  return !f || it.files.some((x) => x.path.startsWith(`${f}/`));
}

/** The node of value `name` in `facet`, created when new (case-insensitive match). */
function tagNode(s: Session, facet: string, name: string) {
  const clean = name.trim().replace(/\s+/g, " ");
  if (!clean) throw new Error("Please type a tag.");
  if (!(s.lib.facets ?? []).some((f) => f.id === facet)) throw new Error("That tag group no longer exists. Try refreshing.");
  if (facet === "type" && !s.settings.types.some((t) => t.toLowerCase() === clean.toLowerCase()))
    throw new Error(`“${clean}” is not one of this library’s types.`);
  let node = [...s.lib.nodes.values()].find((n) => n.type === facet && n.name.toLowerCase() === clean.toLowerCase());
  if (!node) {
    node = { id: s.lib.nextNodeId++, type: facet, name: clean, status: "confirmed" };
    s.lib.nodes.set(node.id, node);
  }
  return node;
}

/** Give `it` tag `node` from `source`; a type replaces the item's type. Returns whether it is new on the item. */
function giveTag(s: Session, it: MItem, node: MNode, source: string) {
  const tags = (it.itags ??= []);
  if (node.type === "type") it.itags = tags.filter((t) => t.id === node.id || t.removed || s.lib.nodes.get(t.id)?.type !== "type");
  const had = it.itags.find((t) => t.id === node.id);
  if (had && !had.removed) {
    if (source === "user") had.source = "user";
    return false;
  }
  if (had) Object.assign(had, { removed: false, source });
  else it.itags.push({ id: node.id, source });
  return true;
}

/** The show an episode belongs to ("" for a video of no show), like the core's shelf. */
const showOf = (it: MItem) => (it.fields.show ?? "").toLowerCase();

function showsOf(lib: MLibrary): Show[] {
  const shows = new Map<string, MItem[]>();
  for (const it of lib.items) shows.set(showOf(it), [...(shows.get(showOf(it)) ?? []), it]);
  return [...shows.entries()]
    .sort(([a], [b]) => (a === "" ? 1 : b === "" ? -1 : collator.compare(a, b)))
    .map(([key, items]) => {
      const eps = [...items].sort((a, b) => collator.compare(a.fields.code ?? "", b.fields.code ?? ""));
      const seasons = [...new Set(eps.map((i) => i.fields.season ?? ""))];
      const count = (list: MItem[], r: ReadingStatus) => list.filter((i) => i.reading === r).length;
      const begun = count(eps, "read") + count(eps, "reading") > 0;
      const next = begun && key ? (eps.find((i) => i.reading === "reading") ?? eps.slice(eps.map((i) => i.reading).lastIndexOf("read") + 1).find((i) => i.reading !== "read")) : undefined;
      return {
        key,
        name: eps[0].fields.show ?? "",
        episodes: eps.length,
        watched: count(eps, "read"),
        watching: count(eps, "reading"),
        seasons: seasons.map((name) => {
          const of = eps.filter((i) => (i.fields.season ?? "") === name);
          return { name, episodes: of.length, watched: count(of, "read") };
        }),
        coverUid: eps[0].uid,
        next: next ? { uid: next.uid, code: next.fields.code ?? null, title: next.fields.episode_title ?? null } : null,
        thumb: null,
        nextThumb: null,
      };
    });
}

function setReading(it: MItem, reading: ReadingStatus) {
  it.reading = reading;
  if (reading !== "unmarked") return;
  it.progress = undefined;
  it.position = undefined;
}

const itemYear = (it: MItem) => Number(it.fields.year ?? it.fields.aired?.slice(0, 4) ?? 0);

function baseList(lib: MLibrary, q: ItemQuery): MItem[] {
  let list = lib.items;
  if (q.show != null) list = list.filter((i) => showOf(i) === q.show);
  switch (q.list ?? "all") {
    case "review": list = list.filter((i) => i.status === "proposed"); break;
    case "unsorted": list = list.filter((i) => i.status === "inbox"); break;
    case "matched": list = list.filter((i) => i.matched); break;
    case "duplicates": list = list.filter((i) => i.duplicate); break;
    case "missing": list = list.filter((i) => i.missing); break;
  }
  // A place: items with every one of its values (folder-level values or tags).
  for (const id of q.place ?? []) {
    const node = lib.nodes.get(id);
    if (node && (lib.facets ?? []).some((f) => f.id === node.type)) list = list.filter((i) => applied(i).some((t) => t.id === id));
    else list = list.filter((i) => i.place.includes(id));
  }
  if (q.folder) list = list.filter((i) => inFolder(i, q.folder!));
  if (q.search?.trim()) {
    const terms = q.search.toLowerCase().split(/\s+/).filter(Boolean);
    list = list.filter((i) => {
      const tags = applied(i).map((t) => lib.nodes.get(t.id)?.name ?? "").join(" ");
      const hay = `${i.title} ${Object.values(i.fields).join(" ")} ${tags} ${i.files[0]?.path ?? ""}`.toLowerCase();
      return terms.every((t) => hay.includes(t));
    });
  }
  return list;
}

function facetInfo(s: Session, id: string, label: string): Facet {
  const ids = new Set([...s.lib.nodes.values()].filter((n) => n.type === id).map((n) => n.id));
  const values = new Set<number>();
  let items = 0;
  for (const it of s.lib.items) {
    const mine = applied(it).filter((t) => ids.has(t.id));
    mine.forEach((t) => values.add(t.id));
    if (mine.length) items++;
  }
  return { id, label, values: values.size, items, folderLevel: s.settings.tagLevels.includes(id), derived: false };
}

/** A place's values as breadcrumbs, outermost first. */
function ancestors(lib: MLibrary, place: number[]): NodeRef[] {
  return place.flatMap((id) => {
    const n = lib.nodes.get(id);
    return n ? [{ id: n.id, type: n.type, name: n.name }] : [];
  });
}

/** The title as lists show it, like the app's `catalog::display_title`: ", Vol. N" added when the title doesn't already name the volume ("v03", "Vol. 3", "#3", or its last number). */
export function displayTitle(title: string, fields: Record<string, string>) {
  const volume = fields.volume?.trim();
  if (!volume) return title;
  const lower = title.toLowerCase();
  if (!/^\d+$/.test(volume)) return lower.split(/[^\p{L}\p{N}]+/u).includes(volume.toLowerCase()) ? title : `${title}, Vol. ${volume}`;
  const wanted = Number(volume);
  let last: number | null = null;
  for (const m of lower.matchAll(/\d+/g)) {
    const n = Number(m[0]);
    if (n === wanted && /(?:^|[^\p{L}\p{N}])(?:volume|vol|v|book|tome|band|#)[. ]*$/u.test(lower.slice(0, m.index))) return title;
    last = n;
  }
  return last === wanted ? title : `${title}, Vol. ${volume}`;
}

function summary(lib: MLibrary, it: MItem): ItemSummary {
  return {
    uid: it.uid,
    title: displayTitle(it.title, it.fields),
    status: it.status,
    path: ancestors(lib, it.place),
    fields: it.fields,
    thumb: shownCover(it)?.url ?? null,
    thumbLarge: shownCover(it)?.url ?? null,
    fileCount: it.files.length,
    size: it.files.reduce((a, f) => a + f.size, 0),
    duplicate: it.duplicate,
    missing: it.missing,
    onlineOnly: !!it.onlineOnly,
    reading: it.reading ?? "unmarked",
    progress: it.progress ?? null,
    readKind: isVideo({ formats: itemFormats(it.files) }) ? null : isImageFolder(it) ? "comic" : readFile(it) ? kindOf(readFile(it)!.path) : null,
    formats: itemFormats(it.files),
    facts: { ...it.details, ...it.fields },
    folder: it.files[0].path.split("/").slice(0, -1).join("/"),
    added: new Date(Date.UTC(2026, 0, 1) + it.added * 36e5).toISOString(),
  };
}

/** A folder of images (it has `page` files): read as one comic of its images, filed as one folder. */
const isImageFolder = (it: MItem) => it.files.some((f) => f.role === "page");

/** The file the reader opens: the preferred one that can be read, else a main one, else any. */
function readFile(it: MItem) {
  const ok = it.files.filter((f) => f.state !== "missing" && kindOf(f.path));
  return ok.find((f) => f.preferred) ?? ok.find((f) => f.role === "main") ?? ok[0] ?? null;
}

// ---- Reader ----------------------------------------------------------------------------

/** Open books: token → item. */
const books = new Map<string, { uid: string; title: string; kind: ReaderBook["kind"]; pages: number; lookup: boolean }>();
/** Libraries where one indexed PDF was made online-only after indexing (search shows it "online-only"). */
const evicted = new WeakSet<MLibrary>();
const COMIC_PAGES = 24;
const PDF_PAGES = 14;
/**
 * Open `file` of `it` under a fresh token (as the shell's `open_chosen`). A `lookup` (a search hit)
 * leaves the reading status and position alone.
 */
function openBook(it: MItem, file: FileEntry, lookup = false): ReaderBook {
  const folder = isImageFolder(it);
  const kind = folder ? "comic" : kindOf(file.path)!;
  if (kind === "pdf" && DEMO.has("norender")) throw new Error("PDF pages can't be shown on this computer. Open it in your PDF app instead.");
  if (kind === "pdf" && DEMO.has("bigpdf")) throw new Error("This PDF is too large to show here. Open it in your PDF app.");
  const token = Math.random().toString(16).slice(2).padEnd(16, "0") + Math.random().toString(16).slice(2).padEnd(16, "0");
  const pages = folder
    ? it.files.filter((f) => f.state === "present").length
    : kind === "comic" ? COMIC_PAGES : kind === "pdf" ? PDF_PAGES : kind === "image" ? 1 : 0;
  // A supplement is its own document: its title says which file it is.
  const title = file.role === "main" || file.preferred ? it.title : `${it.title} (${file.path.split("/").pop()})`;
  books.set(token, { uid: it.uid, title, kind, pages, lookup });
  if (!lookup) it.reading = forward(it.reading ?? "unmarked", "reading");
  const series = it.place[it.place.length - 1] ?? it.uid;
  return {
    token,
    uid: it.uid,
    kind,
    title,
    pages,
    sizes: kind === "pdf" ? Array.from({ length: pages }, (): [number, number] => [595, 842]) : [],
    position: it.position ?? null,
    reading: it.reading ?? "unmarked",
    rtl: rtlSeries.has(series),
    path: file.path,
    lookup,
  };
}

const rank = (r: ReadingStatus) => (r === "read" ? 2 : r === "reading" ? 1 : 0);
const forward = (from: ReadingStatus, to: ReadingStatus) => (rank(to) > rank(from) ? to : from);

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

function renderTarget(s: Session, it: MItem, file: string): string {
  const path = ancestors(s.lib, it.place);
  const vals: Record<string, string> = { ...it.fields };
  for (const n of path) vals[n.type] = n.name;
  const base = file.split("/").pop()!;
  const ext = base.split(".").pop()!;
  if (isImageFolder(it)) {
    // One folder named after the item, keeping the file names.
    const dir = s.info.kind === "comics" ? `${vals.publisher}/${vals.series}/${vals.series} v${String(vals.volume).padStart(2, "0")}` : [...path.map((n) => n.name), it.title].join("/");
    return `${dir}/${base}`;
  }
  if (s.info.kind === "comics") {
    if (it.files[0]?.path !== file) return `${vals.publisher}/${vals.series}/${base}`;
    return `${vals.publisher}/${vals.series}/${vals.series} v${String(vals.volume).padStart(2, "0")}.${ext}`;
  }
  return [...path.map((n) => n.name), base].join("/");
}

function emit<T>(set: Set<(p: T) => void>, p: T) {
  set.forEach((cb) => cb(p));
}

function emitScan(progress: ScanProgress) {
  const p = scanAuto ? { ...progress, auto: true } : progress;
  lastScan = ["done", "cancelled", "error"].includes(p.phase) ? null : p;
  emit(scanListeners, p);
}

function nodeRefIsNew(s: Session, id: number) {
  return s.lib.nodes.get(id)?.status === "proposed";
}

/** Place an item (accepted, not yet organized on disk) and confirm its path. */
function acceptOne(lib: MLibrary, it: MItem, place: number[]) {
  it.place = place;
  it.status = "accepted";
  it.placed = false;
  it.proposal = null;
  it.hint = null;
  for (const id of place) {
    const n = lib.nodes.get(id);
    if (n) n.status = "confirmed";
  }
  // Like the core's refresh after a placement: items of the same series follow.
  const name = lib.nodes.get(place[place.length - 1])?.name.toLowerCase();
  for (const o of lib.items) {
    if (o.hint && o.status === "inbox" && o.hint.series.toLowerCase() === name) {
      o.proposal = { id: o.hint.id, place, confidence: 0.82 };
      o.status = "proposed";
      o.hint = null;
    }
  }
}

/** A simulated scan (+ sorting). `confirm`: the user confirmed that vanished files are gone. */
/** Like the core: scans, assignments and new plans wait while an organize is interrupted. */
function refuseWhileInterrupted(s: Session) {
  if (s.journals.some((j) => j.entry.status === "interrupted"))
    throw new Error("An earlier organize was interrupted. Finish it or put everything back first (you'll find it in History).");
}

async function runScan(confirm: boolean) {
  const s = need();
  if (scanTimer) return;
  if (lookupTimer) throw new Error(LOOKING_UP);
  if (filing) throw new Error("Archivist is organizing your files right now. Please wait until it's finished.");
  refuseWhileInterrupted(s);

    const fresh = s.lib.items.length === 0;
    const total = fresh ? (s.info.kind === "ttrpg" ? 240 : 2400) : 5000;
    let done = 0;
    emitScan({ phase: "walking", done: 0, total, currentPath: null, newItems: 0, needsReview: 0 });
    scanTimer = setInterval(() => {
      done = Math.min(total, done + Math.ceil(total / 60));
      const f = done / total;
      const phase = f < 0.15 ? "walking" : f < 0.6 ? "hashing" : "analyzing";
      const step = phase !== "analyzing" ? undefined : f < 0.75 ? "extracting" : f < 0.8 ? "grouping" : f < 0.97 ? "resolving" : "writing";
      // Analysis counts files while extracting and items while resolving.
      const [d, t] = step === "extracting" ? [Math.round(((f - 0.6) / 0.15) * total), total] : step === "resolving" ? [Math.round(((f - 0.8) / 0.17) * total * 0.9), Math.round(total * 0.9)] : [done, total];
      emitScan({ phase, step, done: d, total: step === "grouping" || step === "writing" ? 0 : t, currentPath: `Downloads/file_${done}.cbz`, newItems: 0, needsReview: 0 });
      if (done >= total) {
        clearInterval(scanTimer!);
        scanTimer = null;
        let added = 0;
        if (fresh) {
          const lib = s.info.kind === "ttrpg" ? buildTtrpg(true, 23) : s.info.kind === "movies" ? buildMovies(true) : s.info.kind === "tv" ? buildTv(true) : s.info.kind === "comics" ? buildComics(1200, true, 31) : buildComics(400, true, 31);
          markFreshNodes(lib);
          decorate(lib);
          s.lib = lib;
          added = lib.items.length;
        } else {
          const r = rng(Date.now() & 0xffff);
          const leaves = s.lib.items.filter((i) => i.place.length).slice(0, 400);
          for (let i = 0; i < 12; i++) {
            const src = r.pick(leaves);
            s.lib.items.push({
              ...src,
              uid: `itm_new${Date.now().toString(36)}${i}`,
              status: "proposed",
              placed: false,
              place: [],
              duplicate: false,
              missing: false,
              added: s.lib.items.length + 1,
              title: `${src.title} (new scan)`,
              itags: src.itags?.filter((t) => !t.removed).map((t) => ({ ...t })),
              files: src.files.slice(0, 1).map((f) => ({ ...f, hash: fakeHash(r), path: `_Inbox/${f.path.split("/").pop()}` })),
              proposal: { id: s.lib.nextProposalId++, place: src.place, confidence: 0.6 + r.next() * 0.38 },
            });
          }
          added = r.chance(0.5) ? 12 : 0;
          if (!added) s.lib.items.splice(-12);
        }
        if (!s.info.organize) matchSure(s.lib);
        const needsReview = s.lib.items.filter((i) => i.status === "proposed").length;
        const extra: Partial<ScanProgress> = {};
        if (confirm) {
          // The user confirmed: the vanished files are now missing.
          for (const it of s.lib.items.slice(0, 40)) it.missing = true;
        } else if (!fresh && DEMO.has("vanish")) {
          DEMO.delete("vanish");
          Object.assign(extra, { vanished: 3870, suspiciousVanish: true });
        } else if (!fresh && DEMO.has("unreadable")) {
          DEMO.delete("unreadable");
          Object.assign(extra, {
            unreadable: 3,
            unreadablePaths: ["Downloads/broken.cbz", "Marvel/X-Men/X-Men 042.cbz", "Image/Saga/Saga v03.cbz"],
            detailsUnreadable: 2,
            detailsUnreadablePaths: [
              { path: "Image/Paper Girls/Paper Girls 001.cbz", reason: "not a ZIP archive (damaged?)" },
              { path: "Downloads/Locked Rulebook.pdf", reason: "the PDF needs a password" },
            ],
          });
        } else if (!fresh && DEMO.has("parked")) {
          DEMO.delete("parked");
          extra.parked = ["Image/Saga/.archivist-20261121-101500-ab12-3.tmp"];
        }
        if (!fresh && DEMO.has("away") && s.folders?.length) {
          // `?demo=away`: the additional folders' drive is unplugged after the first scan of them.
          if (s.folders.some((f) => !f.available)) extra.unavailableFolders = s.folders.map((f) => f.name);
          s.folders = s.folders.map((f) => ({ ...f, available: false }));
        }
        if (DEMO.has("cloud")) {
          const cloud = s.lib.items.filter((i) => i.onlineOnly).flatMap((i) => i.files.map((f) => f.path)).sort();
          Object.assign(extra, { onlineOnly: cloud.length, onlineOnlyPaths: cloud.slice(0, 50) });
        }
        if (s.settings.ignore.length > 2) extra.excluded = 12;
        if (!fresh) extra.skippedEmpty = 3;
        emitScan({ phase: "done", done: total, total, currentPath: null, newItems: added, needsReview, ...extra });
        // Like the app: covers are rendered after the scan, off the library.
        setTimeout(generateThumbs, 150);
        // `[providers] auto`: the allowed look-ups are asked about the undecided items.
        if (lookupAuto && lookups.some((l) => l.ready)) setTimeout(() => { try { startLookups({ kind: "inbox" }, true); } catch { /* nothing allowed */ } }, 300);
      }
    }, 90);
}

/**
 * Run a journal forwards (`forward`: move files to their new place) or backwards, with
 * progress events and cancel, like the core's apply / undo / resume / rollback.
 */
async function runJournal(s: Session, j: MJournal, phase: PlanProgress["phase"], forward: boolean): Promise<FilingResult> {
  if (filing) throw new Error("Archivist is organizing your files right now. Please wait until it's finished.");
  if (scanTimer) throw new Error("Archivist is still looking through your files. You can organize as soon as it's done.");
  if (lookupTimer) throw new Error(LOOKING_UP);
  filing = true;
  filingCancel = false;
  const todo = j.moves.filter((m) => m.done !== forward);
  const total = todo.length;
  let n = 0;
  try {
    for (const m of todo) {
      if (filingCancel) break;
      await delay(35);
      const it = s.lib.items.find((i) => i.uid === m.uid);
      if (it) it.files = it.files.map((f) => (f.path === (forward ? m.from : m.to) ? { ...f, path: forward ? m.to : m.from } : f));
      m.done = forward;
      n++;
      if (n % 3 === 0 || n === total) emit(planListeners, { planId: j.entry.id, done: n, total, current: forward ? m.to : m.from, phase });
    }
    const finished = !filingCancel || n === total;
    const uids = Object.keys(j.prev);
    if (finished) {
      for (const uid of uids) {
        const it = s.lib.items.find((i) => i.uid === uid);
        if (!it) continue;
        it.status = forward ? "filed" : j.prev[uid];
        it.placed = forward;
      }
    }
    const moved = j.moves.filter((m) => m.done).length;
    const folders = new Set(j.moves.filter((m) => m.done).map((m) => m.to.split("/").slice(0, -1).join("/"))).size;
    j.entry = finished
      ? forward
        ? { ...j.entry, status: "applied", interrupted: null, moves: moved, summary: j.entry.catalogOnly ? `Sorted ${uids.length} items inside Archivist` : `Moved ${moved} files into ${folders} folders` }
        : { ...j.entry, status: "undone", interrupted: null, summary: `Moved ${j.moves.length} files back` }
      : { ...j.entry, status: "interrupted", interrupted: forward ? "organize" : "undo", moves: moved, summary: forward ? `Interrupted after moving ${moved} files` : "Interrupted while putting files back" };
    emit(planListeners, { planId: j.entry.id, done: n, total: n, current: null, phase: finished ? "done" : "cancelled" });
    return { entry: { ...j.entry }, moved: forward ? n : 0, restored: forward ? 0 : n, failed: [], cancelled: !finished };
  } finally {
    filing = false;
    filingCancel = false;
  }
}

/** Like the app: the scan held back on open runs once nothing is interrupted any more. */
function afterRecovery(s: Session) {
  if (!s.journals.some((j) => j.entry.status === "interrupted")) setTimeout(() => runScan(false).catch(() => undefined), 200);
}

// ---- Cloud files: download / free up space ---------------------------------------------
// Like the app: one request at a time, with simulated progress; a rescan follows.

let cloudTimer: ReturnType<typeof setInterval> | null = null;
let cloudStop: (() => void) | null = null;
let lastCloud: CloudProgress | null = null;
const cloudListeners = new Set<(p: CloudProgress) => void>();
const GB = 1024 ** 3;

/** Freeing up is offered when the library is in a sync folder (`?demo=cloud` or `sync`). */
const inSyncFolder = (s: Session) => DEMO.has("cloud") || s.info.warnings.some((w) => w.kind === "sync-folder");
/** `?demo=lowspace`: little room left on the drive. */
const freeSpace = () => (DEMO.has("lowspace") ? 0.35 * GB : 2.1 * GB);
const fileBytes = (it: MItem) => it.files.filter((f) => f.state !== "missing").reduce((a, f) => a + f.size, 0);
const canDownload = (it: MItem) => !!it.onlineOnly && !it.missing;
const canFreeUp = (s: Session, it: MItem) => inSyncFolder(s) && !it.onlineOnly && !it.missing && it.files.some((f) => f.state === "present");

function cloudItems(s: Session, action: CloudAction, scope: CloudScope): MItem[] {
  const pool = scope.kind === "items" ? scope.uids.map((u) => s.lib.items.find((i) => i.uid === u)).filter((i): i is MItem => !!i) : s.lib.items.filter((i) => i.onlineOnly);
  return pool.filter((it) => (action === "download" ? canDownload(it) : canFreeUp(s, it)));
}

function itemCloud(s: Session, it: MItem): ItemCloud {
  return { download: canDownload(it) ? fileBytes(it) : null, freeUp: canFreeUp(s, it) ? fileBytes(it) : null, useFinder: false };
}

function emitCloud(p: CloudProgress) {
  lastCloud = p.phase === "running" ? p : null;
  emit(cloudListeners, p);
}

function startCloud(s: Session, action: CloudAction, scope: CloudScope) {
  if (cloudTimer) throw new Error(lastCloud?.action === "free-up" ? "Archivist is already freeing up space. You can start another request as soon as it's done." : "Archivist is already downloading files. You can start another as soon as it's done, or stop it.");
  const items = cloudItems(s, action, scope);
  if (!items.length) throw new Error(action === "download" ? "These files are already on this computer." : "There's nothing here to free up.");
  const sizes = items.map(fileBytes);
  const total = sizes.reduce((a, b) => a + b, 0);
  let i = 0;
  let got = 0;
  let doneBytes = 0;
  const progress = (phase: CloudProgress["phase"]): CloudProgress => ({
    action,
    phase,
    filesTotal: items.length,
    filesDone: i,
    bytesTotal: total,
    bytesDone: doneBytes + (phase === "running" ? got : 0),
    waiting: items.slice(i).map((it) => it.uid),
    current: action === "download" && phase === "running" && items[i] ? { uid: items[i].uid, fraction: sizes[i] ? got / sizes[i] : 0 } : null,
    failed: 0,
    failedPaths: [],
    notFinished: 0,
  });
  const finish = (phase: CloudProgress["phase"]) => {
    clearInterval(cloudTimer!);
    cloudTimer = null;
    cloudStop = null;
    emitCloud(progress(phase));
    // Like the app: what changed on disk shows after a rescan.
    if (i > 0) setTimeout(() => runScan(false).catch(() => undefined), 300);
  };
  emitCloud(progress("running"));
  cloudStop = () => finish("cancelled");
  cloudTimer = setInterval(() => {
    const it = items[i];
    // Each file takes about a second to download; freeing up is quicker.
    got = action === "download" ? Math.min(sizes[i], got + Math.max(sizes[i] / 8, 1)) : sizes[i];
    if (got >= sizes[i]) {
      if (action === "download") {
        it.onlineOnly = false;
        it.files = it.files.map((f) => (f.state === "pending" ? { ...f, state: "present", hash: f.hash || fakeHash(rng(it.title.length)), mediaType: f.mediaType || "application/zip" } : f));
      } else {
        it.onlineOnly = true;
        it.files = it.files.map((f) => (f.state === "present" ? { ...f, state: "pending" } : f));
      }
      doneBytes += sizes[i];
      got = 0;
      i++;
    }
    if (i >= items.length) finish("done");
    else emitCloud(progress("running"));
  }, action === "download" ? 120 : 260);
}

/** Search inside files (`./indexing`): a pass after every scan while it is on. */
const indexMock = createIndexMock({
  info: () => session?.info ?? null,
  files: () => session?.lib.items.flatMap((it) => it.files) ?? [],
  busy: () => (scanTimer ? "scan" : filing ? "organize" : lookupTimer ? "lookups" : null),
});
scanListeners.add((p) => {
  if (p.phase === "done") setTimeout(indexMock.afterScan, 0);
});

export const mockBackend: Backend = {
  kind: "mock",
  ...indexMock.methods,

  async coreVersion() {
    return "0.1.0-mock";
  },
  async presets() {
    await delay(60);
    return PRESETS;
  },
  async pickFolder(title) {
    await delay(200);
    return title.toLowerCase().includes("open") ? recent[0].root : "D:\\Libraries\\Graphic Novels";
  },

  async folderGuess(root) {
    await delay(400);
    if (/movie/i.test(root)) return { kind: "movies", mostly: "videos", count: 312, files: 330 };
    return { kind: "comics", mostly: "comics", count: 1210, files: 1290 };
  },

  async libraryCreate(root, name, kind, organize) {
    await delay(300);
    const schema = PRESET_SCHEMA[kind] ?? PRESET_SCHEMA.custom;
    const info: LibraryInfo = { root, name, kind, ...schema, tagLevels: [], organize: organize ?? false, ...typesOf(kind), warnings: warningsFor(root), session: nextSession++ };
    openSession(info, emptyLibrary(kind));
    // Like the app: the first scan starts by itself.
    setTimeout(() => mockBackend.scanStart().catch(() => undefined), 300);
    return info;
  },
  async libraryOpen(root, force) {
    await delay(250);
    if (DEMO.has("elsewhere") && !force) return { kind: "open-elsewhere", host: "STUDIO-PC", since: new Date(Date.now() - 6e5).toISOString() };
    if (DEMO.has("damaged")) return { kind: "catalog-damaged", wrongLibrary: false, missing: false, backup: backupsFor()[0] };
    if (DEMO.has("missing")) return { kind: "catalog-damaged", wrongLibrary: false, missing: true, backup: backupsFor()[0] };
    if (force) DEMO.add("took-over");
    const known = recent.find((r) => r.root === root);
    const kind = known?.kind ?? (/rpg|tabletop/i.test(root) ? "ttrpg" : "comics");
    const schema = PRESET_SCHEMA[kind] ?? PRESET_SCHEMA.custom;
    if (known && !known.available) throw new Error("That folder can't be found. If it's on an external drive, check that the drive is connected.");
    if (filing) throw new Error("Archivist is organizing your files right now. Please wait until it's finished.");
    const info: LibraryInfo = { root, name: known?.name ?? root.split(/[\\/]/).pop() ?? "Library", kind, ...schema, tagLevels: [], organize: !DEMO.has("catalog"), ...typesOf(kind), warnings: warningsFor(root), session: nextSession++ };
    DEMO.delete("took-over");    openSession(info, kind === "ttrpg" ? buildTtrpg(false) : kind === "movies" ? buildMovies(false) : kind === "tv" ? buildTv(false) : kind === "books" ? buildBooks(false) : buildComics(1950, false));
    // Like the app: opening a library checks for changes and sorts anything new, unless
    // an organize was interrupted (the user decides first).
    if (!session!.journals.some((j) => j.entry.status === "interrupted")) setTimeout(() => mockBackend.scanStart().catch(() => undefined), 300);
    return { kind: "opened", info };
  },
  async libraryRestoreBackup(root) {
    await delay(600);
    DEMO.delete("damaged");
    DEMO.delete("missing");
    return mockBackend.libraryOpen(root);
  },
  async libraryNewCatalog(root) {
    await delay(400);
    DEMO.delete("missing");
    return mockBackend.libraryOpen(root);
  },
  async onFilesChanged(cb) {
    // `?demo=changes`: files change on disk after a while.
    const timer = DEMO.has("changes") ? setTimeout(() => session && cb({ session: session.info.session }), 15_000) : undefined;
    return () => clearTimeout(timer);
  },
  async onTakenOver() {
    // One computer in the browser.
    return () => undefined;
  },
  async libraryClose() {
    if (filing) throw new Error("Archivist is organizing your files right now. Please wait until it's finished.");
    if (cloudTimer) {
      clearInterval(cloudTimer);
      cloudTimer = null;
      cloudStop = null;
      lastCloud = null;
    }
    if (scanTimer) {
      clearInterval(scanTimer);
      scanTimer = null;
      lastScan = null;
    }
    if (lookupTimer) {
      clearInterval(lookupTimer);
      lookupTimer = null;
      lastLookup = null;
    }
    session = null;
    stopThumbs();
    indexMock.close();
  },
  async libraryDelete() {
    const s = needIdle();
    if (s.journals.some((j) => j.entry.status === "interrupted"))
      throw new Error("An Organize run was interrupted. Finish or undo it first, so no half-moved files are lost.");
    const { root, name } = s.info;
    await delay(500);
    await mockBackend.libraryClose();
    const i = recent.findIndex((r) => r.root === root);
    if (i >= 0) recent.splice(i, 1);
    return { name, root, indexBytes: 0, metaBytes: s.lib.items.length * 2_400, leftover: null, error: null };
  },
  async libraryRecentRemove(root) {
    const i = recent.findIndex((r) => r.root === root);
    if (i >= 0) recent.splice(i, 1);
  },
  async libraryRecent() {
    await delay(80);
    return [...recent].sort((a, b) => b.openedAt.localeCompare(a.openedAt));
  },
  async libraryStats() {
    await delay(60);
    const { lib } = need();
    let review = 0, unsorted = 0, duplicates = 0, matched = 0, missing = 0, toOrganize = 0, accepted = 0;
    for (const it of lib.items) {
      if (it.status === "proposed") review++;
      if (it.status === "inbox") unsorted++;
      if (it.status === "accepted") accepted++;
      if (it.duplicate) duplicates++;
      if (it.matched) matched++;
      if (it.missing) missing++;
      if (it.status === "filed" && !it.placed) toOrganize++;
    }
    return { all: lib.items.length, review, unsorted, duplicates, matched, missing, searchable: lib.items.filter((i) => itemFormats(i.files).some((f) => f.format === "PDF" || f.format === "EPUB")).length, toOrganize, accepted };
  },

  async scanStart(auto) {
    scanAuto = !!auto;
    return runScan(false);
  },
  async scanConfirmMissing() {
    return runScan(true);
  },
  async scanStatus() {
    return session && scanTimer ? lastScan : null;
  },
  async scanCancel() {
    if (scanTimer) {
      clearInterval(scanTimer);
      scanTimer = null;
      emitScan({ phase: "cancelled", done: 0, total: 0, currentPath: null, newItems: 0, needsReview: 0 });
    }
  },
  async onScanProgress(cb): Promise<Unlisten> {
    scanListeners.add(cb);
    return () => scanListeners.delete(cb);
  },
  async onThumbsReady(cb): Promise<Unlisten> {
    thumbListeners.add(cb);
    return () => thumbListeners.delete(cb);
  },

  async itemsQuery(q) {
    await delay(90);
    const { lib } = need();
    const list = baseList(lib, q).filter((i) => matchesTags(lib, i, q.tags));
    const title = (a: MItem, b: MItem) => collator.compare(displayTitle(a.title, a.fields), displayTitle(b.title, b.fields));
    const sorted = [...list].sort((a, b) => {
      if (q.show != null && !q.sort) return collator.compare(a.fields.code ?? "", b.fields.code ?? "");
      if (q.sort === "added") return b.added - a.added;
      if (q.sort === "size") return b.files[0].size - a.files[0].size;
      if (q.sort === "year") return itemYear(b) - itemYear(a) || title(a, b);
      if (q.sort === "aired") return (b.fields.aired ?? "").localeCompare(a.fields.aired ?? "") || title(a, b);
      return title(a, b);
    });
    if (q.reverse) sorted.reverse();
    const offset = q.cursor ? Number(q.cursor) : 0;
    const limit = q.limit ?? 500;
    const page = sorted.slice(offset, offset + limit);
    return {
      items: page.map((i) => summary(lib, i)),
      total: sorted.length,
      nextCursor: offset + limit < sorted.length ? String(offset + limit) : null,
    };
  },
  async showsList() {
    await delay(80);
    return showsOf(need().lib);
  },
  async itemGet(uid) {
    await delay(70);
    const { lib } = need();
    const it = lib.items.find((i) => i.uid === uid);
    if (!it) throw new Error(`Item ${uid} not found`);
    const item: Item = {
      ...summary(lib, it),
      files: it.files.map(withFormat),
      signals: it.signals,
      tags: applied(it)
        .map((t) => ({ t, n: lib.nodes.get(t.id) }))
        .filter((x) => !!x.n)
        .map(({ t, n }) => ({ id: n!.id, facet: n!.type, name: n!.name, source: t.source })),
      details: { ...(it.details ?? {}) },
      matched: !!it.matched && it.status === "accepted",
      partOf: null,
      parts: [],
      cloud: itemCloud(need(), it),
      cover: coverStatus(it),
    };
    if (it.status === "proposed" && it.proposal) item.path = ancestors(lib, it.proposal.place);
    return item;
  },

  async ontologyTree() {
    await delay(80);
    const s = need();
    const levels = s.info.levels.filter((id) => !s.info.tagLevels.includes(id));
    // Like the core: the tree is the places items share, so a value sits under every parent it is used with.
    const rows = new Map<string, OntologyNode>();
    const add = (place: number[], pending: boolean) => {
      place.forEach((id, i) => {
        const n = s.lib.nodes.get(id);
        if (!n) return;
        const path = place.slice(0, i + 1);
        const key = path.join("/");
        const row = rows.get(key) ?? { id, type: n.type, name: n.name, status: n.status, path, count: 0, pending: 0 };
        if (pending) row.pending = (row.pending ?? 0) + 1;
        else row.count++;
        rows.set(key, row);
      });
    };
    const tagCounts = new Map<number, number>();
    for (const it of s.lib.items) {
      for (const t of applied(it)) tagCounts.set(t.id, (tagCounts.get(t.id) ?? 0) + 1);
      if (it.place.length) add(it.place, false);
      else if (it.status === "proposed" && it.proposal) add(it.proposal.place, true);
    }
    for (const n of s.lib.nodes.values())
      if (!levels.includes(n.type)) rows.set(String(n.id), { id: n.id, type: n.type, name: n.name, status: n.status, path: [n.id], count: tagCounts.get(n.id) ?? 0 });
    const types = [
      ...levels.map((id) => ({ id, label: TYPE_LABELS[id] ?? id, hierarchical: true })),
      ...(s.lib.facets ?? []).map((f) => ({ id: f.id, label: f.label, hierarchical: false })),
    ];
    return { types, nodes: [...rows.values()] };
  },
  async nodeCreate(type, name) {
    await delay();
    const { lib } = needIdle();
    const clean = name.trim();
    const existing = [...lib.nodes.values()].find((n) => n.type === type && n.name.toLowerCase() === clean.toLowerCase());
    if (existing) return { ...existing, path: [existing.id], count: 0 };
    const id = lib.nextNodeId++;
    const node = { id, type, name: clean, status: "confirmed" as const };
    lib.nodes.set(id, node);
    return { ...node, path: [id], count: 0 };
  },
  async nodeConfirm(id) {
    await delay();
    const n = needIdle().lib.nodes.get(id);
    if (n) n.status = "confirmed";
  },
  async nodeRename(id, name) {
    await delay();
    const n = needIdle().lib.nodes.get(id);
    if (n) { n.name = name; n.status = "confirmed"; }
  },
  async nodeMerge(id, intoId) {
    await delay();
    const { lib } = needIdle();
    const merge = (from: number, into: number) => {
      for (const it of lib.items) {
        if (it.itags?.some((t) => t.id === from)) {
          const had = it.itags.find((t) => t.id === into);
          it.itags = had ? it.itags.filter((t) => t.id !== from) : it.itags.map((t) => (t.id === from ? { ...t, id: into } : t));
        }
        it.place = it.place.map((id) => (id === from ? into : id));
        if (it.proposal) it.proposal.place = it.proposal.place.map((id) => (id === from ? into : id));
      }
      lib.nodes.delete(from);
    };
    merge(id, intoId);
    const into = lib.nodes.get(intoId);
    if (into) into.status = "confirmed";
  },
  async nodeReject(id) {
    await delay();
    const { lib } = needIdle();
    // Like the core: refused while a filed item uses it; accepted items and suggestions lose their place.
    if (lib.items.some((it) => it.status === "filed" && it.place.includes(id))) throw new Error("Items filed there would lose their place. Move them first.");
    for (const it of lib.items) {
      if (it.place.includes(id)) { it.place = []; it.status = "inbox"; }
      if (it.proposal?.place.includes(id)) { it.proposal = null; it.status = "inbox"; }
    }
    lib.nodes.delete(id);
  },

  async proposalsList() {
    await delay(120);
    const s = need();
    const { lib } = s;
    const items: ItemProposal[] = lib.items
      .filter((i) => i.status === "proposed" && i.proposal)
      .map((i): ItemProposal => ({
        id: i.proposal!.id,
        item: { ...summary(lib, i), path: ancestors(lib, i.proposal!.place) },
        suggestion: ancestors(lib, i.proposal!.place).map((n) => ({ ...n, isNew: nodeRefIsNew(s, n.id) })),
        confidence: i.proposal!.confidence,
        // Mock places are always complete; the core decides this for real.
        confident: i.proposal!.confidence >= HIGH_CONFIDENCE,
        missing: null,
        signals: i.signals,
        fileName: i.files[0]?.path.split("/").pop() ?? "",
        // Like the core: an extracted name that matched nothing known may be taught.
        teach: ancestors(lib, i.proposal!.place)
          .filter((n) => nodeRefIsNew(s, n.id))
          .map((n) => ({ level: n.type, value: n.name })),
      }))
      .concat(
        lib.items
          .filter((i) => i.status === "inbox" && i.hint)
          .map((i) => ({
            id: i.hint!.id,
            item: summary(lib, i),
            suggestion: [],
            confidence: 0,
            confident: false,
            // A series without a publisher: the level above the deepest one.
            missing: s.info.levels[s.info.levels.length - 2] ?? null,
            signals: i.signals,
            fileName: i.files[0]?.path.split("/").pop() ?? "",
            teach: [],
          })),
      )
      .sort((a, b) => b.confidence - a.confidence);
    const nodes: NodeProposal[] = [...lib.nodes.values()]
      .filter((n) => n.status === "proposed")
      .map((n) => {
        const users = lib.items.filter((i) => i.proposal?.place.includes(n.id));
        const first = users[0]?.proposal?.place ?? [n.id];
        const norm = (x: string) => x.toLowerCase().replace(/[^a-z0-9]/g, "").replace(/^the/, "").replace("dungeonsanddragons", "dd");
        const similar = [...lib.nodes.values()]
          .filter((o) => o.id !== n.id && o.type === n.type && o.status === "confirmed" && (norm(o.name) === norm(n.name) || norm(o.name).startsWith(norm(n.name).slice(0, 4))))
          .slice(0, 3)
          .map((o) => ({ id: o.id, type: o.type, name: o.name }));
        return {
          node: { ...n, path: first.slice(0, first.indexOf(n.id) + 1), count: 0, pending: users.length },
          parentPath: ancestors(lib, first.slice(0, first.indexOf(n.id))),
          itemCount: users.length,
          examples: users.slice(0, 3).map((u) => u.title),
          similar,
        };
      })
      .filter((n) => n.itemCount > 0)
      .sort((a, b) => Number(b.similar.length > 0) - Number(a.similar.length > 0) || b.itemCount - a.itemCount);
    // The mock never adds files late.
    return { items, nodes, attachments: [] };
  },
  async attachmentDecide() {
    await delay(80);
    needIdle();
    throw new Error("This file is no longer waiting for a decision.");
  },
  async proposalAccept(ids, place) {
    await delay(ids.length > 20 ? 400 : 120);
    const { lib } = needIdle();
    const set = new Set(ids);
    let n = 0;
    for (const it of lib.items) {
      if (it.proposal && set.has(it.proposal.id)) {
        acceptOne(lib, it, place ?? it.proposal.place);
        n++;
      } else if (it.hint && place != null && set.has(it.hint.id)) {
        acceptOne(lib, it, place);
        n++;
      }
    }
    return n;
  },
  async proposalAcceptAll(minConfidence = HIGH_CONFIDENCE) {
    await delay(400);
    const { lib } = needIdle();
    let n = 0;
    for (const it of lib.items) {
      if (it.proposal && it.proposal.confidence >= minConfidence) {
        acceptOne(lib, it, it.proposal.place);
        n++;
      }
    }
    return n;
  },
  async proposalReject(ids) {
    await delay();
    const set = new Set(ids);
    let n = 0;
    for (const it of needIdle().lib.items)
      if (it.proposal && set.has(it.proposal.id)) {
        it.proposal = null;
        it.status = "inbox";
        n++;
      } else if (it.hint && set.has(it.hint.id)) {
        it.hint = null;
        n++;
      }
    return n;
  },

  async itemAssignPath(uid, names) {
    await delay();
    const s = needIdle();
    refuseWhileInterrupted(s);
    const { lib } = s;
    const it = lib.items.find((i) => i.uid === uid);
    if (!it) throw new Error("This item no longer exists. Try refreshing.");
    const clean = names.map((n) => n.trim()).filter(Boolean);
    if (!clean.length) throw new Error("Please type a name.");
    const place = clean.slice(0, s.info.levels.length).map((name, depth) => {
      const type = s.info.levels[depth];
      let node = [...lib.nodes.values()].find((n) => n.type === type && n.name.toLowerCase() === name.toLowerCase());
      if (!node) {
        node = { id: lib.nextNodeId++, type, name, status: "confirmed" };
        lib.nodes.set(node.id, node);
      }
      return node.id;
    });
    acceptOne(lib, it, place);
    return place;
  },

  async assistantStatus() {
    await delay(60);
    const s = need();
    const items = s.lib.items.filter((i) => !i.missing && !i.onlineOnly).length;
    return {
      allowed: assistantAllowed.has(s.info.root),
      progress: { items, done: Math.floor(items * 0.3), queued: 0 },
      command: String.raw`C:\Users\you\AppData\Local\archivist\archivist-app.exe`,
      args: ["mcp"],
    };
  },
  async assistantClients() {
    await delay(80);
    return mcpClients.map((c) => ({ ...c }));
  },
  async assistantConnect(id) {
    await delay(400);
    const c = mcpClients.find((x) => x.id === id);
    if (!c) throw new Error(`There is no app ${id}.`);
    if (id === "vs-code")
      throw new Error(String.raw`C:\Users\you\AppData\Roaming\Code\User\mcp.json isn't plain JSON (it may have comments), so Archivist left it alone. Copy the configuration under “Another app that speaks MCP” into it by hand.`);
    c.connection = "yes";
    const where: Record<string, string> = {
      "claude-desktop": String.raw`C:\Users\you\AppData\Roaming\Claude\claude_desktop_config.json`,
      codex: String.raw`C:\Users\you\.codex\config.toml`,
      cursor: String.raw`C:\Users\you\.cursor\mcp.json`,
    };
    const message = id === "claude-code" ? "Added Archivist to Claude Code, for every project." : `Added Archivist to ${where[id]}.`;
    return { message, clients: await mockBackend.assistantClients() };
  },
  async assistantAllow(allow) {
    const s = need();
    if (allow) assistantAllowed.add(s.info.root);
    else assistantAllowed.delete(s.info.root);
    return mockBackend.assistantStatus();
  },
  async assistantReset() {
    await delay(120);
    return 12;
  },
  async onAssistantImported() {
    return () => undefined;
  },
  async onSuggested() {
    return () => undefined;
  },

  async itemsForgetMissing(uids) {
    await delay(150);
    const s = needIdle();
    refuseWhileInterrupted(s);
    // The mock's missing items have no file left: forgetting them removes the item.
    const gone = s.lib.items.filter((it) => it.missing && (!uids || uids.includes(it.uid)));
    const remove = new Set(gone.map((it) => it.uid));
    s.lib.items = s.lib.items.filter((it) => !remove.has(it.uid));
    return { items: gone.length, files: gone.reduce((n, it) => n + it.files.length, 0) };
  },

  async itemsUnplace(uids) {
    await delay();
    const s = needIdle();
    refuseWhileInterrupted(s);
    for (const uid of uids) {
      const it = s.lib.items.find((i) => i.uid === uid);
      if (!it) throw new Error("This item no longer exists. Try refreshing.");
      if (it.status !== "accepted" || !it.place.length) throw new Error("This item is not waiting to be organized.");
      // A match that was wrong isn't suggested again.
      it.proposal = it.matched ? null : { id: s.lib.nextProposalId++, place: it.place, confidence: 0.9 };
      it.status = it.matched ? "inbox" : "proposed";
      it.matched = false;
      it.place = [];
    }
  },

  async facetsList() {
    await delay(60);
    const s = need();
    const out: Facet[] = (s.lib.facets ?? []).map((f) => facetInfo(s, f.id, f.label));
    const decades = s.lib.items.map(itemDecade).filter((d) => d != null);
    out.push({ id: DECADE.id, label: DECADE.label, values: new Set(decades).size, items: decades.length, folderLevel: false, derived: true });
    return out;
  },
  async facetAdd(label) {
    await delay();
    const s = needIdle();
    const name = label.trim();
    if (!name) throw new Error("Please give the group a name.");
    const facets = (s.lib.facets ??= []);
    if (facets.some((f) => f.label.toLowerCase() === name.toLowerCase())) throw new Error(`There is already a group called “${name}”.`);
    const base = name.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "") || "tags";
    let id = base;
    for (let n = 2; facets.some((f) => f.id === id) || s.info.levels.includes(id) || id === DECADE.id; n++) id = `${base}_${n}`;
    facets.push({ id, label: name });
    return facetInfo(s, id, name);
  },
  async facetRename(id, label) {
    await delay();
    const f = needIdle().lib.facets?.find((x) => x.id === id);
    if (!f) throw new Error("That group no longer exists. Try refreshing.");
    if (!label.trim()) throw new Error("Please give the group a name.");
    f.label = label.trim();
  },
  async facetRemove(id) {
    await delay();
    const s = needIdle();
    if (s.settings.tagLevels.includes(id)) throw new Error("This group is used for folders. Take it out of Settings › Folder structure first.");
    const ids = new Set([...s.lib.nodes.values()].filter((n) => n.type === id).map((n) => n.id));
    let n = 0;
    for (const it of s.lib.items) {
      if (applied(it).some((t) => ids.has(t.id))) n++;
      if (it.itags) it.itags = it.itags.filter((t) => !ids.has(t.id));
      it.tags = it.tags.filter((t) => !ids.has(t));
    }
    for (const nid of ids) s.lib.nodes.delete(nid);
    s.lib.facets = (s.lib.facets ?? []).filter((f) => f.id !== id);
    return n;
  },
  async facetCounts(q, facet, limit) {
    await delay(50);
    const { lib } = need();
    return facetCounts(lib, baseList(lib, q), q.tags, facet, limit ?? 8);
  },
  async tagValues(facet, search, limit = 8) {
    await delay(40);
    const { lib } = need();
    const words = (search ?? "").toLowerCase().split(/\s+/).filter(Boolean);
    const counts = new Map<number, number>();
    for (const it of lib.items) for (const t of applied(it)) counts.set(t.id, (counts.get(t.id) ?? 0) + 1);
    return [...lib.nodes.values()]
      .filter((n) => n.type === facet)
      .filter((n) => {
        const nameWords = n.name.toLowerCase().split(/[^\p{L}\p{N}]+/u);
        return words.every((w) => nameWords.some((x) => x.startsWith(w)));
      })
      .map((n) => ({ id: n.id, name: n.name, count: counts.get(n.id) ?? 0 }))
      .sort((a, b) => b.count - a.count || collator.compare(a.name, b.name))
      .slice(0, limit);
  },
  async itemTagAdd(uid, facet, name) {
    await delay(80);
    const s = needIdle();
    const it = s.lib.items.find((i) => i.uid === uid);
    if (!it) throw new Error("This item no longer exists. Try refreshing.");
    const clean = name.trim().replace(/\s+/g, " ");
    if (!clean) throw new Error("Please type a tag.");
    if (!(s.lib.facets ?? []).some((f) => f.id === facet)) throw new Error("That tag group no longer exists. Try refreshing.");
    let node = [...s.lib.nodes.values()].find((n) => n.type === facet && n.name.toLowerCase() === clean.toLowerCase());
    if (!node) {
      node = { id: s.lib.nextNodeId++, type: facet, name: clean, status: "confirmed" };
      s.lib.nodes.set(node.id, node);
    }
    const tags = (it.itags ??= []);
    const had = tags.find((t) => t.id === node!.id);
    if (had) Object.assign(had, { removed: false, source: had.removed ? "user" : had.source });
    else tags.push({ id: node.id, source: "user" });
    return { id: node.id, facet, name: node.name, source: tags.find((t) => t.id === node!.id)!.source };
  },
  async itemTagRemove(uid, id) {
    await delay(80);
    const it = needIdle().lib.items.find((i) => i.uid === uid);
    const t = it?.itags?.find((x) => x.id === id);
    if (t) t.removed = true;
  },
  async tagsRemoveSource(source) {
    await delay(200);
    let n = 0;
    for (const it of needIdle().lib.items)
      for (const t of it.itags ?? [])
        if (!t.removed && t.source === source) {
          t.removed = true;
          n++;
        }
    return n;
  },
  async tagSourceCounts() {
    await delay(50);
    const out: Record<string, number> = {};
    for (const it of need().lib.items) for (const t of applied(it)) out[t.source] = (out[t.source] ?? 0) + 1;
    return out;
  },
  async libraryFolders() {
    await delay(60);
    const s = need();
    return (s.folders ?? []).map((f) => ({ ...f, hint: f.path, items: s.lib.items.filter((i) => i.files.some((x) => x.path.startsWith(`${f.name}:/`))).length }));
  },
  async libraryFolderAdd(path) {
    await delay(200);
    const s = needIdle();
    refuseWhileInterrupted(s);
    if ((s.folders ?? []).some((f) => f.path === path)) throw new Error("This folder is part of this library already.");
    const base = path.split(/[\\/]/).filter(Boolean).pop() ?? "Folder";
    let name = base;
    for (let n = 2; (s.folders ?? []).some((f) => f.name === name); n++) name = `${base} ${n}`;
    s.folders = [...(s.folders ?? []), { name, path, available: true }];
    // What the scan finds there.
    for (const src of s.lib.items.slice(0, 8))
      s.lib.items.push({
        ...src,
        uid: `${src.uid}_${name.toLowerCase().replace(/\W/g, "")}`,
        title: `${src.title} (${name})`,
        added: s.lib.items.length + 1,
        files: src.files.map((f) => ({ ...f, hash: `${f.hash}${name}`, path: `${name}:/${f.path}` })),
      });
    await runScan(false);
    return name;
  },
  async libraryFolderLocate(name, path) {
    await delay(150);
    const s = needIdle();
    s.folders = (s.folders ?? []).map((f) => (f.name === name ? { ...f, path, available: true } : f));
    DEMO.delete("away");
    await runScan(false);
  },
  async libraryFolderRemove(name) {
    await delay(200);
    const s = needIdle();
    const gone = s.lib.items.filter((i) => i.files.length > 0 && i.files.every((f) => f.path.startsWith(`${name}:/`)));
    s.lib.items = s.lib.items.filter((i) => !gone.includes(i));
    s.folders = (s.folders ?? []).filter((f) => f.name !== name);
    return { items: gone.length, files: gone.reduce((n, i) => n + i.files.length, 0) };
  },
  async foldersList() {
    await delay(60);
    const under = new Map<string, Set<string>>();
    for (const it of need().lib.items)
      for (const f of it.files) {
        const parts = f.path.split("/").slice(0, -1);
        for (let i = 1; i <= parts.length; i++) {
          const key = parts.slice(0, i).join("/");
          if (!under.has(key)) under.set(key, new Set());
          under.get(key)!.add(it.uid);
        }
      }
    return [...under.entries()].map(([path, items]) => ({ path, items: items.size })).sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  },
  async openFolder(path) {
    await delay(40);
    if (!(await this.foldersList()).some((f) => f.path === path)) throw new Error("That folder isn't part of this library.");
  },
  async selectionTags(uids) {
    await delay(40);
    const { lib } = need();
    const want = new Set(uids);
    const counts = new Map<number, number>();
    for (const it of lib.items) if (want.has(it.uid)) for (const t of applied(it)) counts.set(t.id, (counts.get(t.id) ?? 0) + 1);
    return [...counts.entries()]
      .map(([id, count]) => ({ id, count, facet: lib.nodes.get(id)?.type ?? "", name: lib.nodes.get(id)?.name ?? "" }))
      .filter((t) => (lib.facets ?? []).some((f) => f.id === t.facet))
      .sort((a, b) => b.count - a.count || collator.compare(a.name, b.name));
  },
  async itemsTagAdd(uids, facet, name) {
    await delay(150);
    const s = needIdle();
    if (uids.length === 0) throw new Error("Select the items to tag first.");
    const node = tagNode(s, facet, name);
    const want = new Set(uids);
    let tagged = 0;
    let items = 0;
    for (const it of s.lib.items)
      if (want.has(it.uid)) {
        items++;
        if (giveTag(s, it, node, "user")) tagged++;
      }
    return { tag: { id: node.id, facet, name: node.name, source: "user" }, report: { tagged, items, rules: 0 } };
  },
  async itemsTagRemove(uids, id) {
    await delay(150);
    const want = new Set(uids);
    let n = 0;
    for (const it of needIdle().lib.items) {
      if (!want.has(it.uid)) continue;
      const t = it.itags?.find((x) => x.id === id);
      if (t && !t.removed) n++;
      if (t) Object.assign(t, { removed: true, source: "user" });
      else (it.itags ??= []).push({ id, source: "user", removed: true });
    }
    return n;
  },
  async subfolderTags(folder, facet) {
    await delay(120);
    const s = need();
    const prefix = folder ? `${folder}/` : "";
    const all = await this.foldersList();
    const parent = folder.split("/").pop() ?? "";
    const known = (f: string, name: string) =>
      [...s.lib.nodes.values()].find((n) => (n.type === f || (f === "game_system" && n.type === "system")) && n.name.toLowerCase() === name.toLowerCase())?.name;
    const system = parent ? known("game_system", parent) : undefined;
    return all
      .filter((f) => f.path.startsWith(prefix) && f.path.length > prefix.length && !f.path.slice(prefix.length).includes("/"))
      .map((f) => {
        const name = f.path.slice(prefix.length);
        const match = known(facet, name);
        let value = match ?? name.replace(/_/g, " ").replace(/\s+/g, " ").trim();
        if (facet === "game_edition" && system && !value.toLowerCase().startsWith(system.toLowerCase())) value = `${system} ${value}`;
        return { folder: f.path, value, known: match != null, items: f.items };
      });
  },
  async foldersTag(facet, folders, keep) {
    await delay(300);
    const s = needIdle();
    const covered = new Set<string>();
    let tagged = 0;
    let rules = 0;
    for (const f of folders) {
      const node = tagNode(s, facet, f.value);
      if (keep) {
        const list = (s.lib.tagRules ??= []);
        if (!list.some((r) => r.folder === f.folder && r.node === node.id)) {
          list.push({ id: (list[list.length - 1]?.id ?? 0) + 1, folder: f.folder, node: node.id });
          rules++;
        }
      }
      for (const it of s.lib.items)
        if (inFolder(it, f.folder)) {
          covered.add(it.uid);
          if (giveTag(s, it, node, keep ? "folder" : "user")) tagged++;
        }
    }
    return { tagged, items: covered.size, rules };
  },
  async tagRulesList() {
    await delay(50);
    const { lib } = need();
    return (lib.tagRules ?? []).flatMap((r) => {
      const node = lib.nodes.get(r.node);
      if (!node) return [];
      return [{ id: r.id, folder: r.folder, facet: node.type, node: node.id, value: node.name, items: lib.items.filter((i) => inFolder(i, r.folder)).length }];
    });
  },
  async tagRuleRemove(id, keepTags) {
    await delay(150);
    const { lib } = needIdle();
    const rule = lib.tagRules?.find((r) => r.id === id);
    if (!rule) throw new Error("That folder rule no longer exists.");
    lib.tagRules = lib.tagRules!.filter((r) => r.id !== id);
    let n = 0;
    for (const it of lib.items) {
      if (!inFolder(it, rule.folder)) continue;
      const t = it.itags?.find((x) => x.id === rule.node && x.source === "folder" && !x.removed);
      if (!t) continue;
      n++;
      if (keepTags) t.source = "user";
      else it.itags = it.itags!.filter((x) => x !== t);
    }
    return n;
  },

  async planBuild() {
    await delay(500);
    const s = need();
    if (scanTimer) throw new Error("Archivist is still looking through your files. You can organize as soon as it's done.");
    refuseWhileInterrupted(s);
    const byTarget = new Map<string, { it: MItem; from: string; size: number }[]>();
    const duplicates: PlanLeft[] = [];
    const skipped: PlanLeft[] = [];
    let ready = 0;
    for (const it of s.lib.items) {
      if (!(it.status === "accepted" || it.status === "filed") || it.placed) continue;
      if (it.missing) {
        skipped.push({ itemUid: it.uid, title: it.title, path: it.files[0]?.path ?? null, reason: "The file can't be found." });
        continue;
      }
      if (it.onlineOnly) {
        skipped.push({ itemUid: it.uid, title: it.title, path: it.files[0]?.path ?? null, reason: "Online only. Make it available offline to organize it." });
        continue;
      }
      ready++;
      it.files.forEach((f, i) => {
        if (it.duplicate && i === 0) duplicates.push({ itemUid: it.uid, title: it.title, path: `Downloads/${f.path.split("/").pop()}`, reason: "" });
        if (f.path.startsWith("Backup/")) return;
        const to = renderTarget(s, it, f.path);
        const key = to.toLowerCase();
        if (!byTarget.has(key)) byTarget.set(key, []);
        byTarget.get(key)!.push({ it, from: f.path, size: f.size });
      });
    }
    const moves: PlanMove[] = [];
    const collisions: PlanCollision[] = [];
    for (const [, group] of byTarget) {
      const to = renderTarget(s, group[0].it, group[0].from);
      if (group.length > 1) {
        collisions.push({ target: to, titles: group.map((g) => g.it.title), reason: "Two or more files would get the same name here." });
        ready -= new Set(group.map((g) => g.it.uid)).size;
        continue;
      }
      const g = group[0];
      if (g.from === to) continue;
      moves.push({ itemUid: g.it.uid, title: g.it.title, from: g.from, to, size: g.size });
    }
    moves.sort((a, b) => collator.compare(a.to, b.to));
    const groups = new Map<string, PlanGroup>();
    for (const m of moves) {
      const folder = m.to.split("/").slice(0, -1).join("/");
      if (!groups.has(folder)) groups.set(folder, { folder, new: groups.size % 3 === 0, moves: [] });
      groups.get(folder)!.moves.push(m);
    }
    const plan: PlanPreview = {
      id: `plan_${Date.now().toString(36)}`,
      mode: s.settings.filingMode,
      groups: [...groups.values()],
      moveCount: moves.length,
      bytes: moves.reduce((a, m) => a + m.size, 0),
      newFolders: [...groups.values()].filter((g) => g.new).length,
      ready: Math.max(0, ready),
      collisions,
      duplicates: duplicates.slice(0, 12),
      skipped,
    };
    s.plan = plan;
    return plan;
  },
  async planApply(planId, exclude = []) {
    const s = need();
    if (filing) throw new Error("Archivist is organizing your files right now. Please wait until it's finished.");
    if (!s.plan || s.plan.id !== planId) throw new Error("This preview is out of date. Please review it again.");
    const skip = new Set(exclude);
    const plan = s.plan;
    s.plan = null;
    const moves = plan.groups.flatMap((g) => g.moves).filter((m) => !skip.has(m.itemUid));
    const uids = [...new Set(moves.map((m) => m.itemUid))];
    const j: MJournal = {
      entry: { ...hist(`h_${Date.now().toString(36)}`, 0, 0, 0, "interrupted"), interrupted: "organize", items: uids.length, catalogOnly: plan.mode === "catalog-only" },
      moves: moves.map((m) => ({ uid: m.itemUid, hash: "", from: m.from, to: m.to, done: false })),
      prev: Object.fromEntries(uids.map((u) => [u, s.lib.items.find((i) => i.uid === u)?.status ?? "accepted"])),
    };
    s.journals.unshift(j);
    return runJournal(s, j, "applying", true);
  },
  async planUndo(historyId) {
    const s = need();
    const j = s.journals.find((x) => x.entry.id === historyId);
    if (!j) throw new Error("That organize run no longer exists. Try refreshing.");
    if (j.entry.status === "undone" || j.entry.status === "interrupted") throw new Error("This organize can't be undone any more.");
    return runJournal(s, j, "undoing", false);
  },
  async planCancel() {
    filingCancel = true;
  },
  async onPlanProgress(cb): Promise<Unlisten> {
    planListeners.add(cb);
    return () => planListeners.delete(cb);
  },
  async historyList() {
    await delay(90);
    return need().journals.map((j) => ({ ...j.entry }));
  },
  async journalPending() {
    await delay(60);
    return need()
      .journals.filter((j) => j.entry.status === "interrupted")
      .map((j) => ({ ...j.entry }));
  },
  async journalResume(id) {
    const s = need();
    const j = s.journals.find((x) => x.entry.id === id && x.entry.status === "interrupted");
    if (!j) throw new Error("This organize has already been finished. Try refreshing.");
    const r = await runJournal(s, j, "resuming", j.entry.interrupted !== "undo");
    afterRecovery(s);
    return r;
  },
  async journalAdopt() {
    await delay(80);
    needIdle();
  },
  async leftoversFind() {
    await delay(300);
    needIdle();
    return structuredClone(leftovers);
  },
  async leftoversClean(folders, files) {
    needIdle();
    filingCancel = false;
    const report: LeftoversReport = { folders: 0, files: 0, bytes: 0, stopped: false, skipped: [] };
    const total = folders.length + files.length;
    for (const [done, path] of [...folders, ...files].entries()) {
      if (filingCancel) {
        report.stopped = true;
        break;
      }
      for (const cb of leftoverListeners) cb({ done, total });
      await delay(60);
      const folder = leftovers.folders.find((f) => f.path === path);
      if (folder) {
        leftovers.folders = leftovers.folders.filter((f) => f !== folder);
        report.folders++;
        report.bytes += folder.bytes;
        continue;
      }
      for (const k of leftovers.kept) {
        const file = k.files.find((f) => `${k.path}/${f.path}` === path && !f.bound);
        if (!file) continue;
        k.files = k.files.filter((f) => f !== file);
        k.bytes -= file.size;
        report.files++;
        report.bytes += file.size;
      }
    }
    return report;
  },
  async onLeftoversProgress(cb): Promise<Unlisten> {
    leftoverListeners.add(cb);
    return () => leftoverListeners.delete(cb);
  },
  async leftoversPreview(path) {
    await delay(60);
    if (path.endsWith("Read me.txt")) return { kind: "text", text: "Thank you for downloading.\n\nPlease visit www.example.com for more.", cut: false };
    if (path.endsWith(".txt")) return { kind: "text", text: "Video: 2160p\nAudio: English, German\nSubtitles: none", cut: false };
    if (path.endsWith(".png")) return { kind: "image", url: "data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="320" height="180" fill="#3b5bd0"/><text x="60" y="98" fill="white" font-size="22">www.example.com</text></svg>') };
    return { kind: "none" };
  },
  async journalStrays() {
    await delay(60);
    need();
    return DEMO.has("strays") ? ["20261121-153012-ab12 (STUDIO-PC's conflicted copy).json"] : [];
  },
  async journalRollback(id) {
    const s = need();
    const j = s.journals.find((x) => x.entry.id === id && x.entry.status === "interrupted");
    if (!j) throw new Error("This organize has already been finished. Try refreshing.");
    const r = await runJournal(s, j, "rolling-back", j.entry.interrupted === "undo");
    afterRecovery(s);
    return r;
  },

  async backupsList() {
    await delay(80);
    need();
    return backupsFor();
  },
  async backupRestore() {
    const s = needIdle();
    await delay(500);
    // Like the shell: closed and opened again, as a new session.
    s.info = { ...s.info, session: nextSession++ };
    return { outcome: { kind: "opened" as const, info: s.info }, error: null };
  },
  async settingsGet() {
    await delay(80);
    const s = need();
    return JSON.parse(JSON.stringify(s.settings)) as LibrarySettings;
  },
  async settingsSave(settings) {
    await delay(200);
    const s = need();
    s.settings = JSON.parse(JSON.stringify(settings)) as LibrarySettings;
    s.info = { ...s.info, name: settings.name, levels: settings.levels, tagLevels: settings.tagLevels ?? [], template: settings.template, organize: settings.filingMode === "move", types: settings.types, hiddenTypes: settings.hiddenTypes };
    keepFolders(s.lib, settings.keptFolders);
    const r = recent.find((x) => x.root === s.info.root);
    if (r) r.name = settings.name;
    return s.info;
  },

  async providersList() {
    await delay(90);
    need();
    return lookupList();
  },
  async providerAllow(id, configHash) {
    await delay(200);
    needNoLookupRun();
    const l = findLookup(id);
    if (l.configHash !== configHash) throw new Error("This look-up was changed since you looked at it. Please check it again before allowing it.");
    Object.assign(l, { status: "allowed", ready: true, enabled: true });
    return lookupList();
  },
  async providerRevoke(id) {
    await delay(150);
    needNoLookupRun();
    Object.assign(findLookup(id), { status: "not-allowed", ready: false, configHash: hash() });
    return lookupList();
  },
  async providerSetKey(id, keyFor, key) {
    await delay(200);
    needNoLookupRun();
    const l = findLookup(id);
    if (!key.trim()) throw new Error("Please paste the key first.");
    if (l.keyFor !== keyFor) throw new Error("The address of this look-up changed. Please check it again before saving a key.");
    if (l.credential === "login" && key.includes(":"))
      throw new Error("That doesn't look like a Metron API token. To use your user name and password, choose “Use your login instead”.");
    savedKeys.set(keyFor, null);
    return lookupList();
  },
  async providerSetLogin(id, keyFor, user, password) {
    await delay(250);
    needNoLookupRun();
    const l = findLookup(id);
    if (!user.trim()) throw new Error("Please enter your user name.");
    if (user.includes(":")) throw new Error("A user name can't contain “:”. Please check it.");
    if (!password.trim()) throw new Error("Please enter your password.");
    if (l.keyFor !== keyFor) throw new Error("The address of this look-up changed. Please check it again before saving a key.");
    if (l.credential !== "login") throw new Error("This look-up uses an API key, not a login.");
    savedKeys.set(keyFor, user.trim());
    return lookupList();
  },
  async openServicePage(page) {
    console.info("[mock] open in the browser", page);
  },
  async providerClearKey(id, keyFor) {
    await delay(150);
    needNoLookupRun();
    if (findLookup(id).keyFor !== keyFor) throw new Error("The address of this look-up changed. Please check it again before saving a key.");
    savedKeys.delete(keyFor);
    return lookupList();
  },
  async providerModels(service, key) {
    await delay(400);
    if (service === "ollama") return [{ id: "qwen2.5:14b", name: null }, { id: "llama3.3", name: null }];
    if (service === "lmstudio") throw new Error("LM Studio doesn't seem to be running on this computer. Start it and try again.");
    if (key.trim() === "wrong") throw new Error("The service didn't accept this key. Please check that you copied all of it.");
    // Made-up names: the real lists come from the services.
    return [
      { id: `${service}-large`, name: "Large" },
      { id: `${service}-small`, name: "Small" },
    ];
  },
  async providerAdd(draft) {
    await delay(250);
    needNoLookupRun();
    if (draft.kind === "openlibrary" || draft.kind === "metron" || draft.kind === "comicvine" || draft.kind === "tmdb") {
      const id = draft.kind;
      if (!lookups.some((l) => l.id === id)) lookups.push(makeLookup(id, id, { address: id === "openlibrary" ? "https://openlibrary.org" : undefined }));
      return { id, list: lookupList() };
    }
    try {
      if (!/^https?:/.test(new URL(draft.address.trim()).origin)) throw new Error();
    } catch {
      throw new Error("That address doesn't look right. It should start with http:// or https://, for example http://localhost:11434/v1.");
    }
    if (!draft.model.trim()) throw new Error("Please enter the model's name, for example qwen2.5:14b.");
    let id = "ai-model";
    for (let n = 2; lookups.some((l) => l.id === id); n++) id = `ai-model-${n}`;
    lookups.push(makeLookup(id, "llm", { address: draft.address.trim(), model: draft.model.trim(), textChars: draft.textChars }));
    return { id, list: lookupList() };
  },
  async providerRemove(id) {
    await delay(150);
    needNoLookupRun();
    findLookup(id);
    lookups = lookups.filter((l) => l.id !== id);
    return lookupList();
  },
  async providersSetAuto(auto) {
    await delay(120);
    needNoLookupRun();
    lookupAuto = auto;
    return lookupList();
  },
  async providersRun(scope) {
    await delay(120);
    if (scope.kind === "items" && !scope.uids.length) throw new Error("Please choose at least one item first.");
    startLookups(scope, false);
  },
  async providersCancel() {
    lookupCancel?.();
  },
  async providersStatus() {
    return session && lookupTimer ? lastLookup : null;
  },
  async onProvidersProgress(cb): Promise<Unlisten> {
    lookupListeners.add(cb);
    return () => lookupListeners.delete(cb);
  },

  async updateCheck() {
    await delay(400);
    return DEMO.has("update") ? { version: "0.2.0", notes: "Covers for PDFs, and a faster first scan." } : null;
  },
  async updateDownload() {
    await delay(1500);
  },
  async updateRestart() {
    if (filing) throw new Error("Archivist is organizing your files right now. Please wait until it's finished.");
    await delay(400);
    location.reload();
  },

  async openPath(path) {
    console.info("[mock] open", path);
  },

  async cloudPlan(action, scope) {
    await delay(120);
    const s = need();
    const items = cloudItems(s, action, scope);
    const inUse = action === "free-up" ? items.filter((it) => (it.reading === "reading" && (it.progress ?? 0) < 1) || [...books.values()].some((b) => b.uid === it.uid)) : [];
    return {
      action,
      files: items.reduce((a, it) => a + it.files.filter((f) => f.state !== "missing").length, 0),
      bytes: items.reduce((a, it) => a + fileBytes(it), 0),
      items: items.length,
      freeBytes: action === "download" ? freeSpace() : null,
      inUse: inUse.slice(0, 5).map((it) => it.title),
      inUseCount: inUse.length,
      unsupported: 0,
      useFinder: false,
    };
  },
  async cloudStart(action, scope) {
    await delay(80);
    startCloud(need(), action, scope);
  },
  async cloudCancel() {
    cloudStop?.();
  },
  async cloudStatus() {
    return session && cloudTimer ? lastCloud : null;
  },
  async onCloudProgress(cb): Promise<Unlisten> {
    cloudListeners.add(cb);
    return () => cloudListeners.delete(cb);
  },

  async readerOpen(uid) {
    await delay(DEMO.has("slowbook") ? 1200 : 160);
    const { lib } = need();
    const it = lib.items.find((i) => i.uid === uid);
    if (!it) throw new Error("This item no longer exists. Try refreshing the list.");
    const file = readFile(it);
    if (it.onlineOnly || file?.state === "pending") throw new Error("Make it available offline to read it.");
    if (!file) throw new Error("Archivist can't show this kind of file. Use Open to read it in another app.");
    return openBook(it, file);
  },
  async readerOpenContent(hash, at) {
    await delay(DEMO.has("slowbook") ? 1200 : 160);
    if (!/^(b3:)?[0-9a-f]{64}$/i.test(hash)) throw new Error("That isn't a full content hash.");
    const { lib } = need();
    const it = lib.items.find((i) => i.files.some((f) => f.hash === hash));
    const file = it?.files.find((f) => f.hash === hash);
    if (!it || !file) throw new Error("That file isn't in this library.");
    if (file.state === "pending") return { state: "online-only", uid: it.uid, title: it.title };
    if (file.state === "missing") throw new Error("That file is missing. It is no longer in the library, or it can't be found.");
    if (!kindOf(file.path)) throw new Error("Archivist can't show this kind of file. Use Open to read it in another app.");
    const book = openBook(it, file, true);
    const where: ContentAt =
      book.kind === "epub"
        ? { spine: "spine" in at ? at.spine : 0, offset: "spine" in at ? at.offset : 0 }
        : { page: Math.max(0, Math.min(book.pages - 1, "page" in at ? at.page : 0)) };
    // ?demo=newer: the hit's file was replaced; this is "the newer version".
    return { state: "open", book, at: where, newerVersion: DEMO.has("newer") };
  },
  async searchInside(q) {
    await delay(DEMO.has("slowsearch") ? 1500 : 180);
    const { lib } = need();
    // ?demo=searchoff: search inside files is off for this library on this computer.
    if (DEMO.has("searchoff")) return { state: "off" };
    // One PDF that was indexed went online-only since: it shows "online-only" and offers the download.
    if (!evicted.has(lib)) {
      evicted.add(lib);
      const pdfs = lib.items.filter((i) => !i.onlineOnly && i.files[0]?.hash && kindOf(i.files[0].path) === "pdf");
      const it = pdfs[Math.min(4, pdfs.length - 1)];
      if (it) it.files[0] = { ...it.files[0], state: "pending" };
    }
    const items = baseList(lib, { list: q.list, place: q.place })
      .filter((i) => matchesTags(lib, i, q.tags))
      .filter((i) => !q.reading || (i.reading ?? "unmarked") === q.reading);
    const placeOf = (it: MItem) => ancestors(lib, it.place).map((n) => n.name);
    // ?demo=indexing: the first pass is still reading files.
    return mockSearchInside({ items, placeOf, query: q, indexing: DEMO.has("indexing") });
  },
  async readerFind(token, page, terms) {
    await delay(80);
    const book = books.get(token);
    if (!book) throw new Error("This book was closed. Please open it again.");
    if (book.kind !== "pdf") return { matches: [], truncated: false };
    return demoPdfFind(book.title, page, terms);
  },
  async readerFindPages(token, terms, from, until) {
    await delay(120);
    const book = books.get(token);
    if (!book) throw new Error("This book was closed. Please open it again.");
    if (book.kind !== "pdf") return { found: [], next: null, pages: 0 };
    return demoPdfFindPages(book.pages, terms, from, until);
  },
  async readerOutline(token) {
    await delay(60);
    const book = books.get(token);
    if (!book) throw new Error("This book was closed. Please open it again.");
    return book.kind === "pdf" ? demoPdfOutline(book.pages) : [];
  },
  async readerClose(token) {
    books.delete(token);
  },
  async readerProgress(token, pos) {
    const book = books.get(token);
    if (!book) throw new Error("This book was closed. Please open it again.");
    const it = need().lib.items.find((i) => i.uid === book.uid);
    if (!it) throw new Error("This item no longer exists.");
    // A search hit is a look-up: nothing about reading changes.
    if (book.lookup) return { reading: it.reading ?? "unmarked" };
    it.position = pos.position;
    it.progress = pos.finished ? 1 : Math.max(0, Math.min(1, pos.fraction));
    it.reading = forward(it.reading ?? "unmarked", pos.finished ? "read" : "reading");
    return { reading: it.reading };
  },
  async readerSetRtl(token, rtl) {
    const book = books.get(token);
    const it = book && need().lib.items.find((i) => i.uid === book.uid);
    if (!it) return;
    const series = it.place[it.place.length - 1] ?? it.uid;
    if (rtl) rtlSeries.add(series);
    else rtlSeries.delete(series);
  },
  readerPageUrl(book, page, width) {
    void width;
    if (!books.has(book.token)) return "data:,closed";
    // ?demo=pagecrash: page 3 of a PDF can't be drawn (the helper "crashed").
    if (book.kind === "pdf" && page === 2 && DEMO.has("pagecrash")) return "data:image/png;base64,AAAA";
    if (book.kind === "pdf") return demoPdfPage(book.title, page);
    return demoComicPage(book.title, page, book.pages);
  },
  async readerEpubLoader(book) {
    if (!books.has(book.token)) throw new Error("This book was closed. Please open it again.");
    // Like the app: the file list first, then each file when the renderer asks for it.
    const files = new Map(demoEpubFiles("A Quiet Library"));
    const entries = [...files].map(([name, text]) => ({ name, size: new TextEncoder().encode(text).length }));
    return epubLoader(entries, async (name) => {
      await delay(5);
      return new Response(files.get(name) ?? "");
    });
  },
  async itemSetReading(uid, reading) {
    await delay(60);
    const it = need().lib.items.find((i) => i.uid === uid);
    if (!it) throw new Error("This item no longer exists.");
    setReading(it, reading);
    return { reading };
  },
  async itemsSetReading(target: ReadingTarget, reading) {
    await delay(120);
    for (const it of need().lib.items)
      if ("uids" in target ? target.uids.includes(it.uid) : showOf(it) === target.show && (target.season == null || (it.fields.season ?? "") === target.season)) setReading(it, reading);
  },
  async itemSetCover(uid, choice) {
    await delay(60);
    const it = need().lib.items.find((i) => i.uid === uid);
    if (!it) throw new Error("This item no longer exists. Try refreshing.");
    if (choice === "auto") coverChoices.delete(uid);
    else coverChoices.set(uid, choice);
  },
  async revealPath(path) {
    console.info("[mock] reveal", path);
  },

  async onMenu() {
    // No native menu in the browser.
    return () => undefined;
  },
  async menuSetRecentDocuments() {},
  async onOpenDocument() {
    return () => undefined;
  },
};
