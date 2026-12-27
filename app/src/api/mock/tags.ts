// Tags (tag groups, "facets" internally) for the mock backend: generated per item, with where each
// came from, plus the filter and count logic the core runs in SQL.
import type { FacetCounts, FacetValue } from "../types";
import { rng, type MItem, type MLibrary } from "./data";
import { itemFormats } from "./formats";

export interface MTag {
  /** Tag value id (a node of type = the group id). */
  id: number;
  source: string;
  /** Removed by the user: never comes back (a tombstone, like the core's). */
  removed?: boolean;
}

export interface MFacet {
  id: string;
  label: string;
}

export const PRESET_FACETS: Record<string, MFacet[]> = {
  comics: [
    { id: "genre", label: "Genre" },
    { id: "universe", label: "Universe" },
    { id: "imprint", label: "Imprint" },
    { id: "writer", label: "Writer" },
    { id: "artist", label: "Artist" },
    { id: "story_arc", label: "Story arc" },
    { id: "characters", label: "Characters" },
    { id: "format", label: "Format" },
    { id: "age_rating", label: "Age rating" },
    { id: "language", label: "Language" },
  ],
  ttrpg: [
    { id: "game_system", label: "Game system" },
    { id: "game_edition", label: "Edition" },
    { id: "genre", label: "Genre / Setting" },
    { id: "designer", label: "Designer" },
    { id: "level_range", label: "Level range" },
    { id: "edition_era", label: "Edition era" },
  ],
  books: [
    { id: "genre", label: "Genre" },
    { id: "language", label: "Language" },
    { id: "subjects", label: "Subjects" },
  ],
  movies: [
    { id: "genre", label: "Genre" },
    { id: "director", label: "Director" },
    { id: "cast", label: "Cast" },
    { id: "collection", label: "Collection" },
    { id: "studio", label: "Studio" },
    { id: "quality", label: "Quality" },
    { id: "age_rating", label: "Age rating" },
    { id: "language", label: "Language" },
  ],
  tv: [
    { id: "genre", label: "Genre" },
    { id: "cast", label: "Cast" },
    { id: "network", label: "Network" },
    { id: "quality", label: "Quality" },
    { id: "age_rating", label: "Age rating" },
    { id: "language", label: "Language" },
  ],
  custom: [{ id: "genre", label: "Genre" }],
};

export const DECADE = { id: "decade", label: "Decade" };
/** Derived like Decade: the items' file types ("f:PDF"). Shown in "Browse by" only, with two types or more. */
export const FILE_TYPE = { id: "filetype", label: "File type" };

/** Derived: the reading status ("s:read"). The raw statuses are its names; the UI puts them in words. */
export const STATUS = { id: "status", label: "Status" };
const STATUSES = ["unmarked", "reading", "read"];

const ARTISTS = ["Fiona Staples", "Cliff Chiang", "Sean Phillips", "Jamie McKelvie", "Fábio Moon", "David Aja", "Becky Cloonan", "Jock", "Dave Gibbons", "Mitch Gerads"];
const CHARACTERS: Record<string, string[]> = {
  Batman: ["Batman", "Robin", "Alfred Pennyworth", "Joker"],
  Daredevil: ["Daredevil", "Elektra", "Kingpin"],
  "X-Men": ["Wolverine", "Storm", "Cyclops", "Jean Grey"],
  Saga: ["Alana", "Marko", "Hazel", "The Will"],
  Sandman: ["Dream", "Death", "Lucien"],
  Hellboy: ["Hellboy", "Abe Sapien", "Liz Sherman"],
  "Ms. Marvel": ["Kamala Khan"],
  Thor: ["Thor", "Loki", "Jane Foster"],
};
const ARCS = ["Year One", "Born Again", "The Long Halloween", "House of M", "Secret Wars", "Dark Phoenix Saga"];
const DESIGNERS = ["Jeremy Crawford", "Chris Perkins", "Jason Bulmahn", "Logan Bonner", "Sandy Petersen", "John Harper", "Sean McCoy"];

const hashOf = (s: string) => [...s].reduce((a, c) => (a * 31 + c.charCodeAt(0)) >>> 0, 7);

function nodeFor(lib: MLibrary, type: string, name: string): number {
  for (const n of lib.nodes.values()) if (n.type === type && n.name.toLowerCase() === name.toLowerCase()) return n.id;
  const id = lib.nextNodeId++;
  lib.nodes.set(id, { id, type, name, status: "confirmed" });
  return id;
}

/** Give every item its tags and details (deterministic per item). Items that already have them keep them. */
export function decorate(lib: MLibrary) {
  if (!lib.facets) lib.facets = (PRESET_FACETS[lib.kind] ?? PRESET_FACETS.custom).map((f) => ({ ...f }));
  for (const it of lib.items) {
    if (it.itags) continue;
    const r = rng(hashOf(it.uid + it.title));
    const tags: MTag[] = [];
    const add = (facet: string, name: string, source: string) => {
      const id = nodeFor(lib, facet, name);
      if (!tags.some((t) => t.id === id)) tags.push({ id, source });
    };
    const video = lib.kind === "movies" || lib.kind === "tv";
    // The existing genre nodes become genre tags.
    for (const g of it.tags) {
      const n = lib.nodes.get(g);
      if (n) tags.push({ id: g, source: r.chance(0.75) ? (video ? "nfo" : lib.kind === "ttrpg" ? "pdfinfo" : "comicinfo") : video ? "provider:tmdb" : "provider:comicvine" });
    }
    const details: Record<string, string> = {};
    for (const k of ["year", "volume", "issue", "pages", "isbn", "subtitle", "runtime"]) if (it.fields[k]) details[k] = it.fields[k];
    if (lib.kind === "comics") {
      const series = it.fields.series ?? "";
      const pub = it.fields.publisher ?? "";
      if (it.fields.writer) add("writer", it.fields.writer, "comicinfo");
      if (r.chance(0.6)) add("artist", r.pick(ARTISTS), r.chance(0.7) ? "comicinfo" : "provider:comicvine");
      if (/marvel/i.test(pub) && r.chance(0.7)) add("universe", "Marvel Universe", "provider:comicvine");
      if (/dc/i.test(pub) && r.chance(0.7)) add("universe", "DC Universe", "provider:comicvine");
      if (/vertigo/i.test(pub) || ["Sandman", "Hellblazer", "Preacher", "Fables", "Lucifer"].includes(series)) add("imprint", "Vertigo", "comicinfo");
      if (series === "Batman" && r.chance(0.3)) add("imprint", "DC Black Label", "comicinfo");
      for (const c of (CHARACTERS[series] ?? []).slice(0, r.int(1, 4))) add("characters", c, "provider:comicvine");
      if (r.chance(0.12)) add("story_arc", r.pick(ARCS), "provider:comicvine");
      if (it.files[0]?.path.toLowerCase().includes("digital")) add("format", "Digital", "filename");
      else if (r.chance(0.55)) add("format", "TPB", r.chance(0.5) ? "filename" : "comicinfo");
      else if (r.chance(0.2)) add("format", "Hardcover", "comicinfo");
      if (r.chance(0.5)) add("age_rating", r.pick(["Teen", "Teen", "Mature 17+", "Everyone"]), "comicinfo");
      if (r.chance(0.6)) add("language", "English", "comicinfo");
      if (r.chance(0.04)) add("genre", "Favourites", "user");
      if (it.fields.year) details.series_year = String(Number(it.fields.year) - Number(it.fields.volume ?? 1) + 1);
      details.pages = String(r.int(96, 340));
    } else if (lib.kind === "ttrpg") {
      const cat = it.fields.category ?? "";
      const type = /adventure|scenario/i.test(cat) ? "Adventure" : /core/i.test(cat) ? "Core rules" : "Supplement";
      if (it.fields.system && r.chance(0.5)) add("game_system", it.fields.system, "user");
      if (r.chance(0.4)) add("designer", r.pick(DESIGNERS), "pdfinfo");
      if (type === "Adventure" && r.chance(0.7)) {
        const lo = r.int(1, 5);
        add("level_range", `Levels ${lo}–${lo + r.int(3, 8)}`, "filename");
      }
      if (r.chance(0.5)) add("edition_era", it.fields.edition === "AD&D 2e" || it.fields.edition === "1e" ? "Classic" : "Modern", "user");
    } else if (video) {
      for (const f of ["director", "collection", "network"]) if (it.fields[f]) add(f, it.fields[f], "provider:tmdb");
      if (it.fields.quality) add("quality", it.fields.quality, "filename");
    } else {
      if (r.chance(0.6)) add("language", "English", "opf");
    }
    it.itags = tags;
    it.details = details;
  }
}

export const applied = (it: MItem) => (it.itags ?? []).filter((t) => !t.removed);

export function itemDecade(it: MItem): number | null {
  const y = Number(it.details?.year ?? it.fields.year);
  return Number.isFinite(y) && y >= 1800 && y <= 2200 ? Math.floor(y / 10) * 10 : null;
}

/** The group a filter key belongs to ("t:12" → the tag's group, "d:1990" → "decade"). */
export function keyFacet(lib: MLibrary, key: string): string | null {
  if (key.startsWith("d:")) return DECADE.id;
  if (key.startsWith("f:")) return FILE_TYPE.id;
  if (key.startsWith("s:")) return STATUS.id;
  if (key.startsWith("t:")) return lib.nodes.get(Number(key.slice(2)))?.type ?? null;
  return null;
}

function hasKey(it: MItem, key: string): boolean {
  if (key.startsWith("d:")) return itemDecade(it) === Number(key.slice(2));
  if (key.startsWith("s:")) return (it.reading ?? "unmarked") === key.slice(2);
  if (key.startsWith("f:")) return itemFormats(it.files).some((f) => f.format === key.slice(2).toUpperCase());
  const id = Number(key.slice(2));
  return applied(it).some((t) => t.id === id);
}

/** Values of one group are ORed, groups are ANDed. */
export function matchesTags(lib: MLibrary, it: MItem, keys: string[] | undefined): boolean {
  if (!keys?.length) return true;
  const byFacet = new Map<string, string[]>();
  for (const k of keys) {
    const f = keyFacet(lib, k);
    if (!f) continue;
    if (!byFacet.has(f)) byFacet.set(f, []);
    byFacet.get(f)!.push(k);
  }
  for (const ks of byFacet.values()) if (!ks.some((k) => hasKey(it, k))) return false;
  return true;
}

/** "Browse by" counts: each group counted over `items` with every filter applied except the group's own. */
export function facetCounts(lib: MLibrary, items: MItem[], keys: string[] | undefined, only?: string, limit = 8): FacetCounts[] {
  const groups = [STATUS, ...(lib.facets ?? []), DECADE, FILE_TYPE].filter((f) => !only || f.id === only);
  const out: FacetCounts[] = [];
  for (const f of groups) {
    const others = (keys ?? []).filter((k) => keyFacet(lib, k) !== f.id);
    const counts = new Map<string, FacetValue>();
    for (const it of items) {
      if (!matchesTags(lib, it, others)) continue;
      if (f.id === STATUS.id) {
        const name = it.reading ?? "unmarked";
        const v = counts.get(name) ?? { key: `s:${name}`, name, count: 0 };
        v.count++;
        counts.set(name, v);
        continue;
      }
      if (f.id === DECADE.id) {
        const d = itemDecade(it);
        if (d == null) continue;
        const key = `d:${d}`;
        const v = counts.get(key) ?? { key, name: `${d}s`, count: 0 };
        v.count++;
        counts.set(key, v);
        continue;
      }
      if (f.id === FILE_TYPE.id) {
        for (const { format } of itemFormats(it.files)) {
          const key = `f:${format}`;
          const v = counts.get(key) ?? { key, name: format, count: 0 };
          v.count++;
          counts.set(key, v);
        }
        continue;
      }
      for (const t of applied(it)) {
        const n = lib.nodes.get(t.id);
        if (!n || n.type !== f.id) continue;
        const key = `t:${n.id}`;
        const v = counts.get(key) ?? { key, name: n.name, count: 0 };
        v.count++;
        counts.set(key, v);
      }
    }
    if (!counts.size) continue;
    if (f.id === FILE_TYPE.id && counts.size < 2 && !(keys ?? []).some((k) => k.startsWith("f:"))) continue;
    if (f.id === STATUS.id && counts.size < 2 && !(keys ?? []).some((k) => k.startsWith("s:"))) continue;
    const values = [...counts.values()].sort((a, b) =>
      f.id === STATUS.id ? STATUSES.indexOf(a.name) - STATUSES.indexOf(b.name) : f.id === DECADE.id ? b.name.localeCompare(a.name) : b.count - a.count || a.name.localeCompare(b.name),
    );
    out.push({ id: f.id, label: f.label, total: values.length, values: values.slice(0, limit) });
  }
  return out;
}
