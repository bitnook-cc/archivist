import { BookOpen, Clapperboard, Dices, Library, Shapes, Tv, type LucideIcon } from "lucide-react";

/** Frontend-only presentation for presets (icon, friendlier blurb, example path). */
export const PRESET_META: Record<string, { icon: LucideIcon; noun: string; blurb: string; /** A folder one might leave as it is. */ kept: string; example: string[]; sample: Record<string, string> }> = {
  comics: {
    icon: Library,
    noun: "comics",
    kept: "Unsorted scans",
    blurb: "Graphic novels and trades, sorted by publisher and series.",
    example: ["Image", "Saga", "Saga v01.cbz"],
    sample: { publisher: "Image", series: "Saga", volume: "1", subtitle: "Book One", year: "2012", ext: "cbz", title: "Saga", file: "Saga v01.cbz" },
  },
  ttrpg: {
    icon: Dices,
    noun: "tabletop RPG",
    kept: "Maps",
    blurb: "Rulebooks, adventures and maps, grouped by game and edition.",
    example: ["D&D", "5e", "Core Rulebooks", "Player's Handbook", "PHB.pdf"],
    sample: { system: "D&D", edition: "5e", category: "Core Rulebooks", product: "Player's Handbook", ext: "pdf", file: "PHB.pdf", title: "Player's Handbook" },
  },
  books: {
    icon: BookOpen,
    noun: "books",
    kept: "Course notes",
    blurb: "Novels and non-fiction, sorted by author and series.",
    example: ["Ursula K. Le Guin", "Earthsea", "01 - A Wizard of Earthsea.epub"],
    sample: { author: "Ursula K. Le Guin", series: "Earthsea", series_index: "1", title: "A Wizard of Earthsea", ext: "epub", file: "A Wizard of Earthsea.epub" },
  },
  movies: {
    icon: Clapperboard,
    noun: "movie",
    kept: "Home videos",
    blurb: "Films, each in a folder of its own with its subtitles and poster.",
    example: ["Inception (2010)", "Inception (2010) - 1080p.mkv"],
    sample: { movie: "Inception (2010)", title: "Inception", year: "2010", quality: "1080p", ext: "mkv", file: "Inception.2010.1080p.mkv" },
  },
  tv: {
    icon: Tv,
    noun: "TV",
    kept: "Recordings",
    blurb: "Series, sorted by show and season, one item per episode.",
    example: ["The Wire", "Season 01", "The Wire - S01E02 - The Detail - 720p.mkv"],
    sample: { show: "The Wire", season: "Season 01", code: "S01E02", episode_title: "The Detail", title: "The Detail", quality: "720p", ext: "mkv", file: "the.wire.s01e02.mkv" },
  },
  custom: {
    icon: Shapes,
    noun: "custom",
    kept: "Archive",
    blurb: "Start simple and design your own folder structure.",
    example: ["Category", "Document.pdf"],
    sample: { category: "Reference", file: "Document.pdf", ext: "pdf", title: "Document" },
  },
};

export const presetMeta = (id: string) => PRESET_META[id] ?? PRESET_META.custom;

/** Render a path template with sample values (mirrors the core's template rules loosely). */
export function renderTemplate(template: string, values: Record<string, string>): { path: string; missing: string[] } {
  const missing: string[] = [];
  const segments = template.split("/").map((seg) => {
    let dropped = false;
    // `{field}`, `{field:02}`, `{field?}`, `{field:02?}` and `{ - field?}` (punctuation before
    // the name is written only when the field has a value).
    const out = seg.replace(/\{([^a-z0-9{}]*?)([a-z0-9_]+)(?::(\d+))?(\?)?\}/gi, (_m, pre: string, key: string, padN: string | undefined, opt: string | undefined) => {
      const v = values[key];
      const prefix = pre.trim() ? pre : "";
      if (v == null || v === "") {
        if (opt) {
          if (!prefix) dropped = true;
          return "";
        }
        missing.push(key);
        return `${prefix}‹${key}›`;
      }
      return prefix + (padN && /^\d+$/.test(v) ? v.padStart(Number(padN), "0") : v);
    });
    const trimmed = out.replace(/^[\s\-–]+|[\s\-–]+$/g, "");
    return dropped && !trimmed ? null : trimmed || out;
  });
  return { path: segments.filter((s): s is string => s != null && s !== "").join(" / "), missing };
}

/**
 * Keep the file path pattern in step with the folder order: when the pattern starts with the old
 * folders ("{publisher}/{series}/…"), that start is rewritten for the new ones. A pattern the
 * user shaped by hand is left alone. `tagLevels`: levels that are tag groups (old and new ones), written
 * `{id?}/`.
 */
export function syncTemplate(template: string, oldLevels: string[], newLevels: string[], tagLevels: string[] = []): string {
  // Tag groups used as folders are always optional: items without such a tag skip that folder.
  const tags = new Set(tagLevels);
  const prefix = (levels: string[]) => levels.map((l) => (tags.has(l) ? `{${l}?}/` : `{${l}}/`)).join("");
  const old = prefix(oldLevels);
  if (!oldLevels.length || !template.startsWith(old)) return template;
  return prefix(newLevels) + template.slice(old.length);
}

/** Plain names for the parts of a file path pattern. */
export const PART_LABELS: Record<string, string> = {
  title: "Title",
  volume: "Volume",
  issue: "Issue",
  subtitle: "Subtitle",
  year: "Year",
  movie: "Movie",
  code: "Season and episode number",
  episode_title: "Episode title",
  quality: "Quality",
  cut: "Version",
  part: "Part",
  file: "Original file name",
  ext: "File type",
};
