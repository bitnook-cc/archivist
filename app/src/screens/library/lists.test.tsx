// What lists say and how they are arranged, by the kind of library (the UX audit's findings).
import { describe, expect, it, vi } from "vitest";
import type { ItemSummary, LibraryInfo } from "../../api";
import { coverBadge, hasReading, itemLabel, itemSubtitle, numberBadge, readingWords, runtimeText } from "../../lib/format";
import { homeView, useUI } from "../../state/store";
import { extensionWords } from "./BrowseView";
import { columnsFor } from "./columns";
import { openAction } from "./openItem";
import { markEntries } from "./ReadMark";
import { seasonGroups, watchedText } from "./SeasonHead";
import { leftText } from "./ShowsView";
import { gridRows, moveRow, queryForView } from "./useItemList";

const item = (facts: Record<string, string>, more: Partial<ItemSummary> = {}): ItemSummary =>
  ({ uid: "u", title: "Title", path: [], fields: facts, facts, formats: [], reading: "unmarked", ...more }) as unknown as ItemSummary;
const formats = (format: string) => [{ format, namedAs: null }];
const labels = (kind: string, organize: boolean, inShow = false) => columnsFor({ kind, organize, inShow }).map((c) => c.label);

describe("the second line of an item", () => {
  it("says what tells items of its kind apart", () => {
    expect(itemSubtitle(item({ author: "Le Guin", series: "Earthsea", series_index: "1", year: "1968" }), "books")).toBe("Le Guin · Earthsea 1");
    expect(itemSubtitle(item({ author: "Mary Beard", year: "2015" }), "books")).toBe("Mary Beard · 2015");
    expect(itemSubtitle(item({ system: "Pathfinder", edition: "2e", year: "2019" }), "ttrpg")).toBe("Pathfinder 2e · 2019");
    expect(itemSubtitle(item({ system: "D&D", edition: "D&D 5e" }), "ttrpg")).toBe("D&D 5e");
    expect(itemSubtitle(item({ year: "1982", cut: "Final Cut" }), "movies")).toBe("1982 · Final Cut");
  });

  it("names an episode by its title, without the show inside the show", () => {
    const e = item({ show: "The Wire", season: "Season 01", code: "S01E02", episode_title: "The Detail" }, { title: "The Wire S01E02 - The Detail" });
    expect(itemLabel(e, "tv")).toEqual({ title: "The Detail", subtitle: "The Wire · S01E02" });
    expect(itemLabel(e, "tv", true)).toEqual({ title: "The Detail", subtitle: "S01E02" });
    expect(itemLabel(item({ show: "The Wire", code: "S01E03" }), "tv", true)).toEqual({ title: "S01E03", subtitle: "" });
  });
});

describe("covers", () => {
  it("tell volumes from issues and show a video's quality", () => {
    expect(numberBadge(item({ volume: "1" }))).toBe("Vol. 1");
    expect(numberBadge(item({ volume: "1", issue: "7" }))).toBe("#7");
    expect(coverBadge(item({ quality: "1080p" }, { formats: formats("MKV") }))?.label).toBe("1080p");
    expect(coverBadge(item({}, { formats: formats("MKV") }))).toBeNull();
    expect(coverBadge(item({}, { formats: formats("PDF") }))?.label).toBe("PDF");
  });
});

describe("list columns", () => {
  it("fit the kind of library", () => {
    expect(labels("tv", false)).toEqual(["Show", "Episode", "Title", "Aired", "Watched"]);
    expect(labels("tv", false, true)).not.toContain("Show");
    expect(labels("movies", false)).toEqual(["Title", "Year", "Running time", "Quality", "Watched", "Size"]);
    expect(labels("books", false)).toContain("Author");
    expect(labels("books", true)).toContain("Location");
  });
  it("have a status only while Archivist organizes", () => {
    for (const kind of ["comics", "ttrpg", "books", "movies", "tv"]) {
      expect(labels(kind, true)).toContain("Status");
      expect(labels(kind, false)).not.toContain("Status");
    }
  });
});

describe("reading and opening", () => {
  it("has no reading status for sound, archives and models", () => {
    expect(["MP3", "ZIP", "STL"].some((f) => hasReading(item({}, { formats: formats(f) })))).toBe(false);
    expect(hasReading(item({}, { formats: formats("MOBI") }))).toBe(true);
    expect(markEntries([item({}, { formats: formats("MP3") })], false, () => undefined)).toEqual([]);
  });
  it("offers only the statuses that would change something", () => {
    const names = (reading: ItemSummary["reading"]) => markEntries([item({}, { formats: formats("MKV"), reading })], true, () => undefined).map((e) => (e as { label: string }).label);
    expect(names("read")).toEqual(["Mark as watching", "Mark as not watched"]);
    expect(names("unmarked")).toEqual(["Mark as watched", "Mark as watching"]);
    expect(readingWords(false).unmarked).toBe("Not started");
  });
  it("says what opening does", () => {
    expect(openAction(item({}, { readKind: "epub" })).label).toBe("Read");
    expect(openAction(item({}, { readKind: "epub", reading: "reading", progress: 0.4 })).label).toBe("Continue reading");
    expect(openAction(item({}, { readKind: null, formats: formats("MKV") })).label).toBe("Play");
    expect(openAction(item({}, { readKind: null, formats: formats("MOBI") })).label).toBe("Open");
  });
  it("puts running times in words", () => {
    expect([runtimeText("139"), runtimeText("60"), runtimeText("24"), runtimeText(undefined)]).toEqual(["2 h 19 min", "1 h", "24 min", ""]);
  });
});

describe("moving through rows", () => {
  // Two seasons of 5 and 2 episodes, three in a row.
  const rows = gridRows(7, 3, [0, 5]);
  it("starts a new row for each group", () => {
    expect(rows).toEqual([[0, 3], [3, 5], [5, 7]]);
    expect(gridRows(4, 3)).toEqual([[0, 3], [3, 4]]);
  });
  it("keeps the column, and the ends", () => {
    expect(moveRow(rows, 1, 1)).toBe(4);
    expect(moveRow(rows, 2, 1)).toBe(4);
    expect(moveRow(rows, 4, 1)).toBe(6);
    expect(moveRow(rows, 5, -1)).toBe(3);
    expect(moveRow(rows, 1, -1)).toBe(1);
    expect(moveRow(rows, 6, 1)).toBe(6);
    expect(moveRow(rows, -1, 1)).toBe(0);
  });
});

describe("shows", () => {
  it("groups the episodes by season, with the show's own counts", () => {
    const eps = ["Season 01", "Season 01", "Specials"].map((season) => item({ season }));
    const groups = seasonGroups(eps, { key: "wire", name: "The Wire", seasons: [{ name: "Season 01", episodes: 5, watched: 2 }] });
    expect(groups.map((g) => [g.key, g.start])).toEqual([["Season 01", 0], ["Specials", 2]]);
    expect(watchedText({ episodes: 5, watched: 2 })).toBe("2 of 5 watched");
    expect(leftText({ episodes: 5, watched: 2, watching: 0 })).toBe("3 to watch");
    expect(leftText({ episodes: 5, watched: 0, watching: 0 })).toBe("5 episodes");
    expect(leftText({ episodes: 5, watched: 5, watching: 0 })).toBe("All watched");
  });
  it("is where a TV library opens", () => {
    expect(homeView({ kind: "tv" })).toEqual({ kind: "shows" });
    expect(homeView({ kind: "books" })).toEqual({ kind: "list", list: "all" });
  });
});

describe("sorting", () => {
  it("is asked for where it means something", () => {
    const year = { by: "year", reverse: true } as const;
    expect(queryForView({ kind: "list", list: "all" }, "", [], [], year)).toMatchObject({ sort: "year", reverse: true });
    expect(queryForView({ kind: "list", list: "recent" }, "", [], [], year).sort).toBeUndefined();
    expect(queryForView({ kind: "show", key: "wire", name: "The Wire" }, "", [], [], year)).toEqual({ show: "wire", search: undefined });
  });
  it("is remembered for each library", () => {
    const kept = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) });
    const lib = (root: string) => ({ root, kind: "movies", session: 1 }) as LibraryInfo;
    const ui = useUI.getState();
    ui.openLibrary(lib("/a"));
    ui.setSort({ by: "size", reverse: false });
    ui.openLibrary(lib("/b"));
    expect(useUI.getState().sort.by).toBe("title");
    ui.openLibrary(lib("/a"));
    expect(useUI.getState().sort.by).toBe("size");
    ui.closeLibrary();
    vi.unstubAllGlobals();
  });
});

it("an empty library says what it looks for", () => {
  expect(extensionWords(["mkv", "mp4"])).toBe("MKV and MP4");
  expect(extensionWords(["a", "b", "c", "d", "e", "f", "g"])).toBe("A, B, C, D, E and 2 more");
});
