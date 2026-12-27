import type { FileFormat, ItemStatus, ItemSummary, ReadingStatus, Signal } from "../api";
import type { Tone } from "../ui";

/** The file types (`FileFormat.format`) that are videos: they play in the user's own player. */
const VIDEO_FORMATS = new Set(["MKV", "MP4", "M4V", "WEBM", "MOV", "AVI", "WMV", "MPG", "TS", "FLV", "OGV", "DIVX", "M2TS", "MTS", "VOB", "3GP"]);

/** A movie or an episode: it is watched, not read. */
export const isVideo = (it: Pick<ItemSummary, "formats">) => !!it.formats?.length && VIDEO_FORMATS.has(it.formats[0].format);

/** Libraries of videos: nothing in them has text to search or pages to read. */
export const isVideoLibrary = (kind: string | undefined) => kind === "movies" || kind === "tv";

/** File types that are neither read nor watched: sound, archives, 3D models, subtitles on their own. */
const NO_READING = new Set(["MP3", "WAV", "OGG", "FLAC", "M4A", "M4B", "ZIP", "RAR", "7Z", "STL", "OBJ", "3MF", "IDX", "SUP", "SRT"]);

/** Whether an item has a reading (or watching) status at all. */
export const hasReading = (it: Pick<ItemSummary, "formats">) => !it.formats?.length || !NO_READING.has(it.formats[0].format);

/** The reading statuses in words, for books or for videos. */
export function readingWords(video: boolean): Record<ReadingStatus, string> {
  return video ? { unmarked: "Not watched", reading: "Watching", read: "Watched" } : { unmarked: "Not started", reading: "Reading", read: "Read" };
}

/** The reading bar on a cover: how far it was read, unless it was marked "Not started". */
export function shownProgress(it: Pick<ItemSummary, "reading" | "progress">): number | null {
  if (it.reading === "unmarked") return null;
  if (it.reading === "read") return 1;
  return it.progress ?? null;
}

/** "Read", "40% read", "Watched", or null, for screen readers. */
export function readingText(it: Pick<ItemSummary, "reading" | "progress" | "formats">): string | null {
  if (isVideo(it)) return it.reading === "read" ? "Watched" : it.reading === "reading" ? "Watching" : null;
  if (it.reading === "read") return "Read";
  if (it.reading === "reading") return it.progress ? `${Math.round(it.progress * 100)}% read` : "Reading";
  return null;
}

/** What a file type is, in words ("a ZIP comic"), for the misnamed-file note. */
const FORMAT_WORDS: Record<string, string> = {
  CBZ: "a ZIP comic",
  CBR: "a RAR comic",
  CB7: "a 7z comic",
  PDF: "a PDF",
  EPUB: "an EPUB book",
  ZIP: "a ZIP archive",
  RAR: "a RAR archive",
  "7Z": "a 7z archive",
  JPG: "a JPEG picture",
  PNG: "a PNG picture",
  GIF: "a GIF picture",
  WEBP: "a WebP picture",
};

/** "Named .cbr, actually a ZIP comic", or null when the file name and the content agree. */
export function formatNote(f: FileFormat): string | null {
  if (!f.namedAs) return null;
  return `Named .${f.namedAs}, actually ${FORMAT_WORDS[f.format] ?? `a ${f.format} file`}`;
}

/**
 * The file-type badge of an item: "PDF", "CBZ · PDF" (at most `max` types, then "+1"), with a
 * tooltip only when a file is misnamed. Null when its type isn't known.
 */
export function formatBadge(formats: FileFormat[] | undefined, max = 2): { label: string; title: string | null } | null {
  if (!formats?.length) return null;
  const shown = formats.slice(0, max).map((f) => f.format);
  const more = formats.length - shown.length;
  const notes = formats.map(formatNote).filter((n): n is string => !!n);
  return { label: shown.join(" · ") + (more > 0 ? ` +${more}` : ""), title: notes.length ? notes.join(". ") : null };
}

export function formatBytes(n: number) {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

export const formatNumber = (n: number) => n.toLocaleString();

export function plural(n: number, one: string, many = `${one}s`) {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}

const rtf = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
export function relativeTime(iso: string) {
  const diff = (new Date(iso).getTime() - Date.now()) / 1000;
  const abs = Math.abs(diff);
  if (abs < 60) return "just now";
  if (abs < 3600) return rtf.format(Math.round(diff / 60), "minute");
  if (abs < 86400) return rtf.format(Math.round(diff / 3600), "hour");
  if (abs < 86400 * 30) return rtf.format(Math.round(diff / 86400), "day");
  return new Date(iso).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

export function formatDate(iso: string) {
  return new Date(iso).toLocaleString(undefined, { month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit" });
}

export const STATUS: Record<ItemStatus, { label: string; tone: Tone }> = {
  inbox: { label: "Unsorted", tone: "neutral" },
  proposed: { label: "Needs review", tone: "accent" },
  kept: { label: "Left as it is", tone: "neutral" },
  accepted: { label: "Ready to organize", tone: "primary" },
  filed: { label: "Organized", tone: "success" },
};

/** How to show a status; one this version doesn't know (a newer core) shows plainly instead of failing (F15). */
export function statusOf(status: string): { label: string; tone: Tone } {
  return (STATUS as Record<string, { label: string; tone: Tone }>)[status] ?? { label: status, tone: "neutral" };
}

export function sourceLabel(source: string) {
  if (source === "provider:assistant") return "Assistant";
  if (source.startsWith("provider:")) return "Look-up";
  return (
    {
      path: "Folder name",
      filename: "File name",
      comicinfo: "Details inside the comic",
      opf: "Details inside the eBook",
      pdfinfo: "Details inside the PDF",
      nfo: "The .nfo file next to it",
      user: "Your choice",
      "filename tag": "Tag in the file name",
      inferred: "Similar items",
    }[source] ?? source
  );
}

/** Suggestions at least this confident are "Sure" and can be accepted in bulk (matches the core). */
export const HIGH_CONFIDENCE = 0.8;
const LIKELY = 0.5;

/** Confidence in words: we never show raw percentages. */
export function confidenceLabel(c: number): { label: "Sure" | "Likely" | "Unsure"; tone: Tone; hint: string } {
  if (c >= HIGH_CONFIDENCE) return { label: "Sure", tone: "success", hint: "Strong clues agree on this place." };
  if (c >= LIKELY) return { label: "Likely", tone: "primary", hint: "Good clues, but worth a quick look." };
  return { label: "Unsure", tone: "warning", hint: "Few or conflicting clues. Please check." };
}

/** Plain-language clue. The core sends `text`; this covers older data and the mock. */
export function clueText(s: Signal): string {
  if (s.text) return s.text;
  const what = s.key === "system" ? "game system" : s.key;
  switch (s.source) {
    case "path":
      return `Found “${s.value}” in the folder name`;
    case "filename":
      if (s.key === "volume") return `File name mentions volume ${s.value}`;
      if (s.key === "issue") return `File name mentions issue #${s.value}`;
      if (s.key === "year") return `File name mentions the year ${s.value}`;
      if (s.key === "edition") return `File name mentions the ${s.value} edition`;
      return `File name mentions “${s.value}”`;
    case "comicinfo":
      return `The comic’s details say ${what} is “${s.value}”`;
    case "opf":
      return `The eBook’s details say ${what} is “${s.value}”`;
    case "pdfinfo":
      return `The PDF’s details say ${what} is “${s.value}”`;
    case "nfo":
      return `The .nfo file next to it says ${what} is “${s.value}”`;
    case "user":
      return `You chose “${s.value}” for this before`;
    case "inferred":
      return `Similar items are already under “${s.value}”`;
  }
  if (s.source.startsWith("provider:")) return `A look-up suggested the ${what} “${s.value}”`;
  return `${fieldLabel(s.key)}: ${s.value}`;
}

/** Strength of a single clue in words. */
export function clueStrength(c: number) {
  return c >= 0.85 ? "Strong clue" : c >= 0.6 ? "Good clue" : "Weak clue";
}

export function fieldLabel(key: string) {
  return (
    {
      series: "Series", volume: "Volume", year: "Year", publisher: "Publisher", writer: "Writer",
      system: "Game system", edition: "Edition", category: "Category", product: "Product", pages: "Pages",
      author: "Author", isbn: "ISBN", issue: "Issue", title: "Title",
      code: "Episode", episode_title: "Episode title",
    }[key] ?? key.charAt(0).toUpperCase() + key.slice(1)
  );
}

/** What is known about an item (`facts`), falling back to its own fields. */
export const factsOf = (item: Pick<ItemSummary, "facts" | "fields">): Record<string, string> => item.facts ?? item.fields ?? {};

/** "Pathfinder 2e"; an edition that names its game already ("D&D 5e") stays as it is. */
function gameName(f: Record<string, string>): string {
  const { system, edition } = f;
  if (!system || !edition) return system ?? edition ?? "";
  return edition.toLowerCase().startsWith(system.toLowerCase()) ? edition : `${system} ${edition}`;
}

/** The second line of a card and in Details, by the kind of library: what tells its items apart. */
export function itemSubtitle(item: ItemSummary, kind?: string): string {
  const f = factsOf(item);
  const join = (...parts: (string | undefined | null)[]) => parts.filter((p) => p && p !== item.title).join(" · ");
  if (kind === "movies") return join(f.year, f.cut);
  if (kind === "tv") return join(f.show, f.code);
  if (kind === "books") {
    const number = f.series_index ?? f.volume;
    return join(f.author, f.series ? [f.series, number].filter(Boolean).join(" ") : f.year);
  }
  if (kind === "ttrpg") return join(gameName(f), f.year);
  const parent = item.path.length ? item.path[item.path.length - 1].name : (f.series ?? f.system);
  // A movie's folder is its title and year: said once.
  if (parent && parent === `${item.title} (${f.year})`) return f.year;
  return join(parent || f.edition, f.year);
}

/** An item's name and second line. An episode goes by its own title; inside its show, the show isn't repeated. */
export function itemLabel(item: ItemSummary, kind?: string, inShow = false): { title: string; subtitle: string } {
  const f = factsOf(item);
  if (kind !== "tv" || !f.code) return { title: item.title, subtitle: inShow ? "" : itemSubtitle(item, kind) };
  const title = f.episode_title || f.code;
  const code = f.episode_title ? f.code : "";
  return { title, subtitle: inShow ? code : [f.show, code].filter(Boolean).join(" · ") };
}

/** The number on a cover: "Vol. 1" for a volume, "#1" for an issue. */
export function numberBadge(item: Pick<ItemSummary, "facts" | "fields">): string | undefined {
  const { issue, volume } = item.fields ?? {};
  return issue ? `#${issue}` : volume ? `Vol. ${volume}` : undefined;
}

/** What a cover says about the file: the picture quality of a video ("1080p"), else its type ("PDF"). */
export function coverBadge(item: ItemSummary): { label: string; title: string | null } | null {
  if (!isVideo(item)) return formatBadge(item.formats);
  const quality = factsOf(item).quality;
  return quality ? { label: quality, title: null } : null;
}

/** "2 h 19 min" from minutes; anything else as it is. */
export function runtimeText(minutes: string | undefined): string {
  const n = Number(minutes);
  if (!minutes || !Number.isFinite(n) || n <= 0) return minutes ?? "";
  const h = Math.floor(n / 60);
  return h ? `${h} h${n % 60 ? ` ${n % 60} min` : ""}` : `${n} min`;
}

/** "2 Jun 2002" from "2002-06-02"; anything else as it is. */
export function dayText(day: string | undefined): string {
  if (!day || !/^\d{4}-\d{2}-\d{2}$/.test(day)) return day ?? "";
  return new Date(day).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric", timeZone: "UTC" });
}

/** Color seed so items in the same series share a hue. */
export function coverSeed(item: ItemSummary) {
  return item.fields.series ?? item.path[item.path.length - 1]?.name ?? item.title;
}

export function levelLabel(id: string) {
  return (
    {
      publisher: "Publisher", series: "Series", system: "Game system", edition: "Edition",
      category: "Category", product: "Product", author: "Author", genre: "Genre",
    }[id] ?? id.charAt(0).toUpperCase() + id.slice(1)
  );
}

/** A library path as people read it: the name of an additional folder ("Movies 2:/Heat") without its colon. */
export function showPath(p: string) {
  return p.replace(/^([^/]{2,}):(?=\/|$)/, "$1");
}

export function basename(p: string) {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p;
}
export function dirname(p: string) {
  const parts = p.split("/");
  parts.pop();
  return parts.join("/");
}

/** Plain labels for item details (one value per item). */
export const DETAIL_LABELS: Record<string, string> = {
  author: "Author",
  writer: "Writer",
  series: "Series",
  subtitle: "Subtitle",
  year: "Release year",
  series_year: "Series start year",
  volume: "Volume",
  issue: "Issue",
  issue_count: "Issues",
  series_index: "Number in series",
  pages: "Pages",
  isbn: "ISBN",
  product_code: "Product code",
  cut: "Version",
  aired: "First aired",
  runtime: "Running time",
};
/** Details are shown in this order; others follow alphabetically. */
const DETAIL_ORDER = Object.keys(DETAIL_LABELS);
/** Keys that are the item's name or place, never shown as details (author and series show when they are neither a folder level nor a tag group). */
const NOT_DETAILS = new Set(["title", "product", "publisher", "system", "edition", "category", "episode_title", "code", "season_number", "episode"]);

/** The details worth showing, in order, without folder levels and tag groups. */
export function detailRows(details: Record<string, string> | undefined, skip: Iterable<string>, kind?: string): { key: string; label: string; value: string }[] {
  const hidden = new Set([...skip, ...NOT_DETAILS]);
  const rank = (k: string) => (DETAIL_ORDER.includes(k) ? DETAIL_ORDER.indexOf(k) : DETAIL_ORDER.length);
  return Object.entries(details ?? {})
    .filter(([k, v]) => v && !hidden.has(k))
    .sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b))
    .map(([key, value]) => ({ key, label: key === "year" && kind === "books" ? "Published" : (DETAIL_LABELS[key] ?? fieldLabel(key)), value: key === "runtime" ? runtimeText(value) : key === "aired" ? dayText(value) : value }));
}

const LOOKUP_NAMES: Record<string, string> = { comicvine: "ComicVine", metron: "Metron", openlibrary: "Open Library", tmdb: "TMDB" };

/** The look-up's name for a tag source "provider:<id>" ("ComicVine"), else null. */
export function lookupName(source: string, names?: Record<string, string>): string | null {
  if (!source.startsWith("provider:")) return null;
  const id = source.slice("provider:".length);
  return names?.[id] ?? LOOKUP_NAMES[id] ?? null;
}

/** Where a tag came from, in plain words ("Read from the comic's details", "From ComicVine", "Added by you"). */
export function tagSourceLabel(source: string, names?: Record<string, string>): string {
  if (source.startsWith("provider:")) {
    const name = lookupName(source, names);
    return name ? `From ${name}` : "From a look-up";
  }
  return (
    {
      comicinfo: "Read from the comic’s details",
      opf: "Read from the eBook’s details",
      pdfinfo: "Read from the PDF’s details",
      nfo: "Read from the .nfo file next to it",
      filename: "From the file name",
      folder: "From a folder rule (Settings › Tags)",
      user: "Added by you",
    }[source] ?? "Read from the file"
  );
}

/** The plural of an item type, like the core's (`tags::plural`): "Map" → "Maps", "Bestiary" → "Bestiaries". */
export function pluralType(name: string) {
  const lower = name.toLowerCase();
  if (/[^aeiou]y$/.test(lower)) return `${name.slice(0, -1)}ies`;
  if (/(s|x|z|ch|sh)$/.test(lower)) return `${name}es`;
  return `${name}s`;
}

/** "Maps", "Maps and Tokens", "Maps, Tokens and Handouts". */
export function listWords(words: string[]) {
  if (words.length <= 1) return words.join("");
  return `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}`;
}
