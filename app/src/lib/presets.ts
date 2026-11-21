import { BookOpen, Dices, Library, Shapes, type LucideIcon } from "lucide-react";

/** Frontend-only presentation for presets (icon, friendlier blurb, example path). */
export const PRESET_META: Record<string, { icon: LucideIcon; blurb: string; example: string[]; sample: Record<string, string> }> = {
  comics: {
    icon: Library,
    blurb: "Graphic novels and trades, sorted by publisher and series.",
    example: ["Image", "Saga", "Saga v01.cbz"],
    sample: { publisher: "Image", series: "Saga", volume: "1", year: "2012", ext: "cbz", title: "Saga", file: "Saga v01.cbz" },
  },
  ttrpg: {
    icon: Dices,
    blurb: "Rulebooks, adventures and maps, grouped by game and edition.",
    example: ["D&D", "5e", "Core Rulebooks", "Player's Handbook", "PHB.pdf"],
    sample: { system: "D&D", edition: "5e", category: "Core Rulebooks", product: "Player's Handbook", ext: "pdf", file: "PHB.pdf", title: "Player's Handbook" },
  },
  books: {
    icon: BookOpen,
    blurb: "Novels and non-fiction, sorted by author and series.",
    example: ["Ursula K. Le Guin", "Earthsea", "A Wizard of Earthsea.epub"],
    sample: { author: "Ursula K. Le Guin", series: "Earthsea", series_index: "1", title: "A Wizard of Earthsea", ext: "epub", file: "A Wizard of Earthsea.epub" },
  },
  custom: {
    icon: Shapes,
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
    const out = seg.replace(/\{([a-z0-9_]+)(\?)?(?::(\d+))?\}/gi, (_m, key: string, opt: string | undefined, padN: string | undefined) => {
      const v = values[key];
      if (v == null || v === "") {
        if (opt) {
          dropped = true;
          return "";
        }
        missing.push(key);
        return `‹${key}›`;
      }
      return padN && /^\d+$/.test(v) ? v.padStart(Number(padN), "0") : v;
    });
    const trimmed = out.replace(/^[\s\-–]+|[\s\-–]+$/g, "");
    return dropped && !trimmed ? null : trimmed || out;
  });
  return { path: segments.filter((s): s is string => s != null && s !== "").join(" / "), missing };
}
