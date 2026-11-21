// Reader choices kept on this computer (the reading direction is kept per series, in the library).
import type { Fit, Layout } from "./nav";

export type EpubTheme = "light" | "sepia" | "dark";

export interface PagedPrefs {
  layout: Layout;
  fit: Fit;
}

export interface EpubPrefs {
  /** Percent of the normal size. */
  fontSize: number;
  /** "auto" follows the app (light or dark). */
  theme: EpubTheme | "auto";
}

const KEY = "archivist.reader";

function read<T>(name: string, fallback: T): T {
  try {
    const v = localStorage.getItem(`${KEY}.${name}`);
    return v ? { ...fallback, ...(JSON.parse(v) as T) } : fallback;
  } catch {
    return fallback;
  }
}

function write(name: string, value: unknown) {
  try {
    localStorage.setItem(`${KEY}.${name}`, JSON.stringify(value));
  } catch {
    /* private mode or full: the choice lasts until the reader closes */
  }
}

export const pagedPrefs = (kind: "comic" | "pdf"): PagedPrefs =>
  read<PagedPrefs>(kind, kind === "pdf" ? { layout: "vertical", fit: "width" } : { layout: "single", fit: "page" });
export const savePagedPrefs = (kind: "comic" | "pdf", p: PagedPrefs) => write(kind, p);

export const epubPrefs = (): EpubPrefs => read<EpubPrefs>("epub", { fontSize: 100, theme: "auto" });
export const saveEpubPrefs = (p: EpubPrefs) => write("epub", p);

export const FONT_SIZES = [80, 90, 100, 115, 130, 150, 175, 200];
