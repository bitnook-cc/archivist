// Deterministic fake library data for running the UI in a plain browser.
import { withFormat } from "./formats";
import type { FileEntry, FileRole, ReadingStatus, Signal } from "../types";
import type { MFacet, MTag } from "./tags";

export function rng(seed: number) {
  let a = seed >>> 0;
  const next = () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  return {
    next,
    int: (min: number, max: number) => Math.floor(next() * (max - min + 1)) + min,
    pick: <T,>(arr: readonly T[]): T => arr[Math.floor(next() * arr.length)],
    chance: (p: number) => next() < p,
  };
}
export type Rng = ReturnType<typeof rng>;

export function fakeHash(r: Rng) {
  let s = "b3:";
  for (let i = 0; i < 64; i++) s += "0123456789abcdef"[r.int(0, 15)];
  return s;
}

export interface MNode {
  id: number;
  type: string;
  name: string;
  status: "confirmed" | "proposed";
}

export interface MItem {
  uid: string;
  title: string;
  status: "inbox" | "proposed" | "kept" | "accepted" | "filed";
  /** The item's place: one value per folder level, outermost first (design §4.3); empty = no place. */
  place: number[];
  fields: Record<string, string>;
  files: FileEntry[];
  signals: Signal[];
  /** Placed by itself (see `Item.matched`). */
  matched?: boolean;
  /** Genre node ids the builders pick (turned into `itags` by `decorate`). */
  tags: number[];
  /** Tags with their source, all groups (see mock/tags.ts). */
  itags?: MTag[];
  /** Details shown in the About section (fields plus series start year, pages…). */
  details?: Record<string, string>;
  duplicate: boolean;
  missing: boolean;
  /** An online-only cloud file that was never read: placed by its name only, no cover, never moved. */
  onlineOnly?: boolean;
  /** Files already sit where the template says. */
  placed: boolean;
  proposal: { id: number; place: number[]; confidence: number } | null;
  /** A suggestion without a place: the series is known, its publisher is not (loose issues). */
  hint?: { id: number; series: string } | null;
  added: number;
  /** Reading status, progress (0..1) and where the reader left off (page index or CFI). */
  reading?: ReadingStatus;
  progress?: number;
  position?: string;
}

export interface MLibrary {
  kind: string;
  nodes: Map<number, MNode>;
  items: MItem[];
  nextNodeId: number;
  nextProposalId: number;
  /** Tag groups of the library (see mock/tags.ts). */
  facets?: MFacet[];
  /** Folder rules: everything under `folder` has tag `node` (source "folder"). */
  tagRules?: { id: number; folder: string; node: number }[];
}

// ---------------------------------------------------------------- comics

const COMICS: Record<string, string[]> = {
  Marvel: [
    "Ms. Marvel", "Daredevil", "Hawkeye", "Immortal Hulk", "Black Panther", "Thor",
    "Doctor Strange", "Moon Knight", "Squirrel Girl", "Fantastic Four", "Silver Surfer",
    "Vision", "She-Hulk", "Captain Marvel", "X-Men", "House of X", "Venom", "Loki",
    "Runaways", "Ultimate Spider-Man", "Iron Man", "Black Widow", "Deadpool", "Wolverine",
  ],
  "DC Comics": [
    "Batman", "Sandman", "Watchmen", "Swamp Thing", "Mister Miracle", "Superman",
    "Wonder Woman", "Nightwing", "Green Lantern", "The Flash", "Batgirl", "Animal Man",
    "Doom Patrol", "Hellblazer", "Preacher", "Y: The Last Man", "Fables", "Lucifer",
    "Aquaman", "Justice League",
  ],
  Image: [
    "Saga", "Paper Girls", "Invincible", "The Walking Dead", "Monstress", "East of West",
    "Descender", "Chew", "The Wicked + The Divine", "Southern Bastards", "Lazarus",
    "Black Science", "Sex Criminals", "Deadly Class", "Low", "Outcast", "Rat Queens",
    "Spawn", "Gideon Falls", "Criminal",
  ],
  "Dark Horse": [
    "Hellboy", "B.P.R.D.", "The Umbrella Academy", "Usagi Yojimbo", "Black Hammer",
    "Lady Killer", "Harrow County", "Mind MGMT", "Sin City", "Abe Sapien",
  ],
  IDW: ["Locke & Key", "Teenage Mutant Ninja Turtles", "Star Trek", "Transformers", "Wynd"],
  "BOOM! Studios": ["Lumberjanes", "Once & Future", "Giant Days", "Mouse Guard", "Coda"],
  Fantagraphics: ["Love and Rockets", "Hate", "Eightball", "Optic Nerve"],
  "Oni Press": ["Scott Pilgrim", "Letter 44", "The Sixth Gun", "Courtney Crumrin"],
  Vertigo: ["100 Bullets", "Scalped", "Transmetropolitan", "DMZ", "The Invisibles"],
  "Top Shelf": ["From Hell", "Essex County", "Blankets", "March"],
};
const NEW_COMIC_SERIES: [string, string][] = [
  ["Image", "The Department of Truth"],
  ["Image", "Ice Cream Man"],
  ["BOOM! Studios", "Something is Killing the Children"],
  ["Mad Cave Studios", "Battlecats"],
  ["Boom Studios", "We Only Find Them When They're Dead"],
];
const WRITERS = [
  "Brian K. Vaughan", "G. Willow Wilson", "Matt Fraction", "Kelly Sue DeConnick", "Neil Gaiman",
  "Alan Moore", "Robert Kirkman", "Marjorie Liu", "Jonathan Hickman", "Tom King", "Mike Mignola",
  "Ed Brubaker", "Jeff Lemire", "Rick Remender", "Gail Simone", "Kieron Gillen", "Al Ewing",
];
const COMIC_GENRES = ["Superhero", "Sci-Fi", "Fantasy", "Horror", "Crime", "Drama", "Humor"];

// ---------------------------------------------------------------- ttrpg

type Tree = Record<string, Record<string, Record<string, string[]>>>;
const TTRPG: Tree = {
  "D&D": {
    "5e": {
      "Core Rulebooks": ["Player's Handbook", "Dungeon Master's Guide", "Monster Manual"],
      Adventures: [
        "Curse of Strahd", "Tomb of Annihilation", "Storm King's Thunder", "Out of the Abyss",
        "Waterdeep: Dragon Heist", "Descent into Avernus", "Rime of the Frostmaiden",
        "Lost Mine of Phandelver", "Princes of the Apocalypse", "Ghosts of Saltmarsh",
      ],
      Supplements: [
        "Xanathar's Guide to Everything", "Tasha's Cauldron of Everything", "Volo's Guide to Monsters",
        "Mordenkainen's Tome of Foes", "Fizban's Treasury of Dragons", "Sword Coast Adventurer's Guide",
      ],
      Settings: ["Eberron: Rising from the Last War", "Explorer's Guide to Wildemount", "Theros"],
    },
    "3.5e": {
      "Core Rulebooks": ["Player's Handbook", "Dungeon Master's Guide", "Monster Manual"],
      Supplements: ["Complete Warrior", "Complete Arcane", "Spell Compendium", "Book of Nine Swords"],
    },
    "AD&D 2e": {
      "Core Rulebooks": ["Player's Handbook", "Dungeon Master Guide"],
      Settings: ["Planescape Campaign Setting", "Dark Sun", "Ravenloft"],
    },
  },
  Pathfinder: {
    "2e": {
      "Core Rulebooks": ["Core Rulebook", "Bestiary", "Gamemastery Guide", "Advanced Player's Guide"],
      Adventures: ["Age of Ashes", "Extinction Curse", "Agents of Edgewatch", "Abomination Vaults"],
    },
    "1e": {
      "Core Rulebooks": ["Core Rulebook", "Bestiary", "Advanced Player's Guide", "Ultimate Magic"],
      Adventures: ["Rise of the Runelords", "Curse of the Crimson Throne", "Kingmaker", "Skull & Shackles"],
    },
  },
  "Call of Cthulhu": {
    "7e": {
      "Core Rulebooks": ["Keeper Rulebook", "Investigator Handbook"],
      Scenarios: ["Masks of Nyarlathotep", "The Haunting", "Horror on the Orient Express", "Doors to Darkness"],
    },
  },
  "Blades in the Dark": { "1e": { "Core Rulebooks": ["Blades in the Dark"], Supplements: ["Deep Cuts"] } },
  Mothership: {
    "1e": {
      "Core Rulebooks": ["Player's Survival Guide", "Warden's Operations Manual"],
      Adventures: ["Gradient Descent", "Dead Planet", "A Pound of Flesh", "Another Bug Hunt"],
    },
  },
  "Delta Green": { "1e": { "Core Rulebooks": ["Agent's Handbook", "Handler's Guide"], Scenarios: ["Impossible Landscapes", "God's Teeth"] } },
  "Mörk Borg": { "1e": { "Core Rulebooks": ["Mörk Borg"], Supplements: ["Feretory", "Heretic"] } },
  "Cyberpunk RED": { "1e": { "Core Rulebooks": ["Core Rulebook", "Easy Mode"], Supplements: ["Black Chrome", "Danger Gal Dossier"] } },
  "Vampire: The Masquerade": { V5: { "Core Rulebooks": ["Corebook"], Supplements: ["Camarilla", "Anarch", "Chicago by Night"] } },
  Shadowrun: { "6e": { "Core Rulebooks": ["Sixth World Core Rulebook"], Supplements: ["Street Wyrd", "Firing Squad"] } },
};
const NEW_TTRPG: [string, string, string, string][] = [
  ["D&D", "5e", "Adventures", "Phandelver and Below"],
  ["Dungeons and Dragons", "5e", "Supplements", "Bigby Presents: Glory of the Giants"],
  ["Pathfinder", "2e", "Adventures", "Season of Ghosts"],
  ["Lancer", "1e", "Core Rulebooks", "Lancer Core Book"],
];
const TTRPG_GENRES = ["Fantasy", "Horror", "Sci-Fi", "Cyberpunk", "Investigation", "OSR"];

// ---------------------------------------------------------------- builder

const pad = (n: number) => String(n).padStart(2, "0");

class Builder {
  lib: MLibrary;
  r: Rng;
  uid = 0;
  constructor(kind: string, seed: number) {
    this.lib = { kind, nodes: new Map(), items: [], nextNodeId: 1, nextProposalId: 1 };
    this.r = rng(seed);
  }
  /** The value `name` of `type` (values are unique per type), created if new. */
  node(type: string, name: string, status: MNode["status"] = "confirmed") {
    for (const n of this.lib.nodes.values()) {
      if (n.type === type && n.name === name) return n.id;
    }
    const id = this.lib.nextNodeId++;
    this.lib.nodes.set(id, { id, type, name, status });
    return id;
  }
  /** A file; its media type follows the extension unless `sniffed` says what it really is. */
  file(path: string, size: number, role: FileRole = "main", preferred = true, sniffed?: string): FileEntry {
    const ext = path.split(".").pop()!.toLowerCase();
    const mediaType =
      sniffed ??
      (ext === "pdf" ? "application/pdf"
      : ext === "epub" ? "application/epub+zip"
      : ext === "mobi" || ext === "azw3" ? "application/x-mobipocket-ebook"
      : ext === "zip" ? "application/zip"
      : ext === "cbr" ? "application/vnd.comicbook-rar"
      : ext === "mkv" ? "video/x-matroska"
      : ext === "mp4" ? "video/mp4"
      : ext === "srt" || ext === "nfo" ? "text/plain"
      : ext === "png" || ext === "jpg" ? `image/${ext === "jpg" ? "jpeg" : "png"}`
      : "application/vnd.comicbook+zip");
    return withFormat({ hash: fakeHash(this.r), path, size, role, preferred, mediaType, state: "present", format: null, namedAs: null });
  }
  push(item: Omit<MItem, "uid" | "added">) {
    const it: MItem = { ...item, uid: `itm_${(++this.uid).toString(36).padStart(5, "0")}`, added: this.uid };
    this.lib.items.push(it);
    return it;
  }
  /** Decide status for an item. fresh = brand-new library just scanned. */
  status(fresh: boolean): { status: MItem["status"]; placed: boolean } {
    const x = this.r.next();
    if (fresh) {
      if (x < 0.82) return { status: "proposed", placed: false };
      if (x < 0.92) return { status: "filed", placed: true };
      return { status: "inbox", placed: false };
    }
    if (x < 0.86) return { status: "filed", placed: true };
    if (x < 0.92) return { status: "filed", placed: false };
    if (x < 0.975) return { status: "proposed", placed: false };
    return { status: "inbox", placed: false };
  }
  confidence() {
    return this.r.chance(0.62) ? 0.85 + this.r.next() * 0.14 : 0.42 + this.r.next() * 0.4;
  }
}

function genreTags(b: Builder, genres: string[]) {
  return genres.map((g) => b.node("genre", g));
}

export function buildComics(target: number, fresh: boolean, seed = 7): MLibrary {
  const b = new Builder("comics", seed);
  const genres = genreTags(b, COMIC_GENRES);
  const series: [number[], string, string, number][] = []; // place, publisher, series, volumes
  for (const [pub, list] of Object.entries(COMICS)) {
    const p = b.node("publisher", pub);
    for (const s of list) series.push([[p, b.node("series", s)], pub, s, b.r.int(3, 26)]);
  }
  const perVolumeTotal = series.reduce((a, s) => a + s[3], 0);
  const scale = target / perVolumeTotal;

  const messy = (s: string, v: number, y: number) =>
    b.r.pick([
      `Downloads/${s.toLowerCase().replace(/[^a-z0-9]+/g, "_")}_v${pad(v)}_(${y})(digital).cbz`,
      `Downloads/Comics/${s} Vol. ${v} (${y}).cbz`,
      `_Inbox/${s} - Volume ${v}.cbz`,
      `Old Drive/comics/${s.replace(/[^A-Za-z0-9]+/g, ".")}.v${pad(v)}.cbz`,
    ]);

  for (const [place, pub, s, vols] of series) {
    const n = Math.max(1, Math.round(vols * scale));
    const startYear = b.r.int(1986, 2018);
    const writer = b.r.pick(WRITERS);
    const tagSet = [b.r.pick(genres), ...(b.r.chance(0.3) ? [b.r.pick(genres)] : [])];
    for (let v = 1; v <= n; v++) {
      const year = startYear + Math.floor(v * 0.8);
      const { status, placed } = b.status(fresh);
      const clean = `${pub}/${s}/${s} v${pad(v)}.cbz`;
      // Some loose downloads are CBRs, and now and then a ".cbr" is really a ZIP (a CBZ).
      const loose = placed ? clean : messy(s, v, year);
      const cbr = !placed && v % 3 === 0;
      const misnamed = cbr && v % 9 === 0;
      const path = placed ? clean : cbr ? loose.replace(/\.cbz$/, ".cbr") : loose;
      const conf = b.confidence();
      const files = [b.file(path, b.r.int(28, 260) * 1_000_000, "main", true, misnamed ? "application/vnd.comicbook+zip" : undefined)];
      if (b.r.chance(0.04)) files.push(b.file(path.replace(/\.cb[zr]$/, ".pdf"), b.r.int(40, 400) * 1_000_000, "alt-format", false));
      b.push({
        title: `${s} v${pad(v)}`,
        status,
        place: status === "filed" ? place : [],
        fields: { series: s, volume: String(v), year: String(year), publisher: pub, writer },
        files,
        signals: comicSignals(b, pub, s, v, year, placed, conf),
        tags: Array.from(new Set(tagSet)),
        duplicate: false,
        missing: false,
        placed,
        proposal: status === "proposed" ? { id: b.lib.nextProposalId++, place, confidence: conf } : null,
      });
    }
  }

  // Brand-new series the analyzer would propose.
  for (const [pub, s] of NEW_COMIC_SERIES) {
    const pubExisting = [...b.lib.nodes.values()].find((n) => n.type === "publisher" && n.name === pub);
    const p = pubExisting ? pubExisting.id : b.node("publisher", pub, "proposed");
    const place = [p, b.node("series", s, "proposed")];
    for (let v = 1; v <= b.r.int(2, 6); v++) {
      const year = 2019 + v;
      const conf = 0.55 + b.r.next() * 0.35;
      b.push({
        title: `${s} v${pad(v)}`,
        status: "proposed",
        place: [],
        fields: { series: s, volume: String(v), year: String(year), publisher: pub },
        files: [b.file(messy(s, v, year), b.r.int(40, 200) * 1_000_000)],
        signals: comicSignals(b, pub, s, v, year, false, conf),
        tags: [b.r.pick(genres)],
        duplicate: false,
        missing: false,
        placed: false,
        proposal: { id: b.lib.nextProposalId++, place, confidence: conf },
      });
    }
  }

  // Loose volumes of a series no publisher is known for: one "Choose a publisher" places the rest.
  for (let v = 1; v <= 3; v++) {
    b.push({
      title: `Black Cloak v${pad(v)}`,
      status: "inbox",
      place: [],
      fields: { volume: String(v) },
      files: [b.file(`Black Cloak/Black Cloak - Vol ${pad(v)}.pdf`, b.r.int(40, 200) * 1_000_000)],
      signals: [{ source: "path", key: "series", value: "Black Cloak", confidence: 0.85, text: "The folder is called “Black Cloak”" }],
      tags: [],
      duplicate: false,
      missing: false,
      placed: false,
      proposal: null,
      hint: { id: b.lib.nextProposalId++, series: "Black Cloak" },
    });
  }

  finishExtras(b);
  return b.lib;
}

function comicSignals(b: Builder, pub: string, s: string, v: number, y: number, placed: boolean, conf: number): Signal[] {
  const out: Signal[] = [];
  if (b.r.chance(0.7)) {
    out.push({ source: "comicinfo", key: "series", value: s, confidence: Math.min(0.99, conf + 0.05) });
    out.push({ source: "comicinfo", key: "publisher", value: pub, confidence: Math.min(0.99, conf) });
  }
  if (placed) out.push({ source: "path", key: "series", value: s, confidence: 0.8 });
  out.push({ source: "filename", key: "volume", value: String(v), confidence: 0.92 });
  out.push({ source: "filename", key: "year", value: String(y), confidence: 0.85 });
  if (b.r.chance(0.15)) out.push({ source: "provider:llm-local", key: "publisher", value: pub, confidence: 0.7 });
  return out;
}

export function buildTtrpg(fresh: boolean, seed = 11): MLibrary {
  const b = new Builder("ttrpg", seed);
  const genres = genreTags(b, TTRPG_GENRES);
  const add = (sys: string, ed: string, cat: string, prod: string, isNew: boolean) => {
    const st = isNew ? "proposed" : "confirmed";
    const sysExisting = [...b.lib.nodes.values()].find((n) => n.type === "system" && n.name === sys);
    const s = sysExisting ? sysExisting.id : b.node("system", sys, st);
    const e = b.node("edition", ed, isNew && !hasNode(b, "edition", ed) ? "proposed" : "confirmed");
    const c = b.node("category", cat, isNew && !hasNode(b, "category", cat) ? "proposed" : "confirmed");
    const place = [s, e, c, b.node("product", prod, st)];
    const { status, placed } = isNew ? { status: "proposed" as const, placed: false } : b.status(fresh);
    const base = placed ? `${sys}/${ed}/${cat}/${prod}` : b.r.pick(["Downloads", "_Inbox", "DriveThruRPG", "Humble Bundle"]);
    const fileBase = placed ? prod : prod.replace(/[^A-Za-z0-9]+/g, "_");
    const files = [b.file(`${base}/${fileBase}.pdf`, b.r.int(20, 380) * 1_000_000)];
    if (b.r.chance(0.35)) files.push(b.file(`${base}/${fileBase} - Maps.zip`, b.r.int(5, 120) * 1_000_000, "supplement", false));
    if (b.r.chance(0.25)) files.push(b.file(`${base}/${fileBase} - Handouts.pdf`, b.r.int(2, 30) * 1_000_000, "supplement", false));
    if (b.r.chance(0.15)) files.push(b.file(`${base}/${fileBase} (Print Friendly).pdf`, b.r.int(10, 90) * 1_000_000, "alt-format", false));
    const conf = isNew ? 0.5 + b.r.next() * 0.3 : b.confidence();
    const signals: Signal[] = [
      { source: "pdfinfo", key: "title", value: prod, confidence: Math.min(0.99, conf + 0.04) },
      { source: "filename", key: "edition", value: ed, confidence: 0.75 },
    ];
    if (placed) signals.push({ source: "path", key: "system", value: sys, confidence: 0.85 });
    if (b.r.chance(0.3)) signals.push({ source: "provider:llm-local", key: "category", value: cat, confidence: 0.72 });
    b.push({
      title: prod,
      status,
      place: status === "filed" ? place : [],
      fields: { system: sys, edition: ed, category: cat, product: prod, year: String(b.r.int(1989, 2024)), pages: String(b.r.int(32, 400)) },
      files,
      signals,
      tags: [b.r.pick(genres)],
      duplicate: false,
      missing: false,
      placed,
      proposal: status === "proposed" ? { id: b.lib.nextProposalId++, place, confidence: conf } : null,
    });
  };
  for (const [sys, eds] of Object.entries(TTRPG))
    for (const [ed, cats] of Object.entries(eds))
      for (const [cat, prods] of Object.entries(cats)) for (const p of prods) add(sys, ed, cat, p, false);
  for (const [sys, ed, cat, p] of NEW_TTRPG) add(sys, ed, cat, p, true);
  finishExtras(b);
  return b.lib;
}

function hasNode(b: Builder, type: string, name: string) {
  for (const n of b.lib.nodes.values()) if (n.type === type && n.name === name) return true;
  return false;
}

/** Sprinkle duplicates, missing files and one name collision. */
function finishExtras(b: Builder) {
  const items = b.lib.items;
  // Something to read in every reader: a small EPUB, and a few items part-way through.
  b.push({
    title: "A Quiet Library",
    status: "inbox",
    place: [],
    fields: { author: "Demo Author" },
    files: [b.file("Books/A Quiet Library.epub", 48_000)],
    signals: [{ source: "opf", key: "title", value: "A Quiet Library", confidence: 0.95 }],
    tags: [],
    duplicate: false,
    missing: false,
    placed: false,
    proposal: null,
  });
  items
    .filter((i) => i.status === "filed")
    .slice(0, 6)
    .forEach((it, i) => {
      if (i < 3) {
        it.reading = "reading";
        it.progress = [0.18, 0.5, 0.82][i];
        it.position = String(Math.round(it.progress * 23));
      } else if (i === 3) {
        it.reading = "read";
        it.progress = 1;
        it.position = "23";
      }
    });
  for (let i = 0; i < Math.max(3, items.length * 0.015); i++) {
    const it = b.r.pick(items);
    it.duplicate = true;
    const f = it.files[0];
    it.files.push({ ...f, path: `Backup/${f.path.split("/").pop()}`, preferred: false });
  }
  for (let i = 0; i < Math.max(2, items.length * 0.006); i++) {
    const it = b.r.pick(items);
    it.missing = true;
    it.files[0] = { ...it.files[0], state: "missing" };
  }
  // A few files are online-only in the cloud and were never read (placeholder items).
  const undecided = items.filter((i) => (i.status === "inbox" || i.status === "proposed") && !i.duplicate && !i.missing && !i.files[0].path.endsWith(".epub"));
  for (let i = 0; i < Math.min(undecided.length, Math.max(3, Math.round(items.length * 0.005))); i++) {
    const it = undecided[(i * 37) % undecided.length];
    it.onlineOnly = true;
    it.files = [{ ...it.files[0], hash: "", mediaType: "", state: "pending" }];
  }
  // Two unplaced copies of the same volume → a collision in the plan.
  const filedUnplaced = items.filter((i) => i.status === "filed" && !i.placed);
  const victim = filedUnplaced[0];
  if (victim) {
    const twin = b.push({
      ...victim,
      files: victim.files.map((f) => ({ ...f, hash: fakeHash(b.r), path: `Old Drive/${f.path.split("/").pop()}` })),
      signals: [...victim.signals],
      proposal: null,
    });
    twin.title = victim.title;
  }
  // A folder of scanned pages: one item, its cover the main image, the rest its pages.
  const folder = "Downloads/Moebius Sketchbook";
  b.push({
    title: "Moebius Sketchbook",
    status: "inbox",
    place: [],
    fields: {},
    files: [
      b.file(`${folder}/cover.jpg`, 2_400_000),
      ...Array.from({ length: 47 }, (_, i) => b.file(`${folder}/page${i + 1}.png`, b.r.int(800, 3200) * 1_000, "page", false)),
    ],
    signals: [{ source: "filename", key: "cleaned", value: "Moebius Sketchbook", confidence: 1 }],
    tags: [],
    duplicate: false,
    missing: false,
    placed: false,
    proposal: null,
  });
}

// ---------------------------------------------------------------- movies and TV

/** Title, year, genre, director, collection. */
const MOVIES: [string, number, string, string, string?][] = [
  ["Alien", 1979, "Horror", "Ridley Scott", "Alien Collection"],
  ["Aliens", 1986, "Action", "James Cameron", "Alien Collection"],
  ["Arrival", 2016, "Science Fiction", "Denis Villeneuve"],
  ["Blade Runner", 1982, "Science Fiction", "Ridley Scott", "Blade Runner Collection"],
  ["Blade Runner 2049", 2017, "Science Fiction", "Denis Villeneuve", "Blade Runner Collection"],
  ["Casablanca", 1942, "Romance", "Michael Curtiz"],
  ["Dune", 2021, "Science Fiction", "Denis Villeneuve", "Dune Collection"],
  ["Dune: Part Two", 2024, "Science Fiction", "Denis Villeneuve", "Dune Collection"],
  ["Fargo", 1996, "Crime", "Joel Coen"],
  ["Heat", 1995, "Crime", "Michael Mann"],
  ["Inception", 2010, "Science Fiction", "Christopher Nolan"],
  ["Mad Max: Fury Road", 2015, "Action", "George Miller"],
  ["Metropolis", 1927, "Science Fiction", "Fritz Lang"],
  ["Parasite", 2019, "Thriller", "Bong Joon Ho"],
  ["Seven Samurai", 1954, "Drama", "Akira Kurosawa"],
  ["Spirited Away", 2001, "Animation", "Hayao Miyazaki"],
  ["The Grand Budapest Hotel", 2014, "Comedy", "Wes Anderson"],
  ["The Thing", 1982, "Horror", "John Carpenter"],
];
/** Show, network, genre, episode titles per season. */
const SHOWS: [string, string, string, string[][]][] = [
  ["The Wire", "HBO", "Crime", [["The Target", "The Detail", "The Buys", "Old Cases", "The Pager"], ["Ebb Tide", "Collateral Damage", "Hot Shots"]]],
  ["Dark", "Netflix", "Mystery", [["Secrets", "Lies", "Past and Present", "Double Lives"], ["Beginnings and Endings", "Dark Matter"]]],
  ["Firefly", "FOX", "Science Fiction", [["Serenity", "The Train Job", "Bushwhacked", "Shindig", "Safe"]]],
  ["Fawlty Towers", "BBC", "Comedy", [["A Touch of Class", "The Builders", "The Wedding Party"], ["Communication Problems", "The Psychiatrist"]]],
];

export function buildMovies(fresh: boolean, seed = 5): MLibrary {
  const b = new Builder("movies", seed);
  MOVIES.forEach(([title, year, genre, director, collection], i) => {
    const place = [b.node("movie", `${title} (${year})`)];
    const { status, placed } = b.status(fresh);
    const quality = b.r.pick(["1080p", "1080p", "2160p", "720p"]);
    const dir = placed ? `${title} (${year})` : `Downloads/${title.replace(/[^A-Za-z0-9]+/g, ".")}.${year}.${quality}.BluRay.x264`;
    const base = placed ? `${dir}/${title.replace(/:/g, "")} (${year}) - ${quality}` : `${dir}/${dir.split("/").pop()}`;
    const files = [b.file(`${base}.mkv`, b.r.int(2_000, 42_000) * 1_000_000)];
    if (i % 2 === 0) files.push(b.file(`${base}.en.srt`, 92_000, "extra", false));
    if (i % 3 === 0) files.push(b.file(`${dir}/poster.jpg`, 410_000, "extra", false));
    const conf = b.confidence();
    b.push({
      title,
      status,
      place: status === "filed" ? place : [],
      fields: { movie: `${title} (${year})`, year: String(year), runtime: String(b.r.int(88, 190)), quality, director, ...(collection ? { collection } : {}) },
      files,
      signals: [{ source: "filename", key: "movie", value: `${title} (${year})`, confidence: 0.9 }],
      tags: [b.node("genre", genre)],
      duplicate: false,
      missing: false,
      placed,
      proposal: status === "proposed" ? { id: b.lib.nextProposalId++, place, confidence: conf } : null,
      reading: i % 4 === 1 ? "read" : i === 2 ? "reading" : undefined,
    });
  });
  return b.lib;
}

export function buildTv(fresh: boolean, seed = 9): MLibrary {
  const b = new Builder("tv", seed);
  for (const [show, network, genre, seasons] of SHOWS)
    seasons.forEach((titles, s) =>
      titles.forEach((name, e) => {
        const season = `Season ${pad(s + 1)}`;
        const place = [b.node("show", show), b.node("season", season)];
        const code = `S${pad(s + 1)}E${pad(e + 1)}`;
        const { status, placed } = b.status(fresh);
        const path = placed ? `${show}/${season}/${show} - ${code} - ${name}.mkv` : `Downloads/${show.replace(/ /g, ".")}.${code}.720p.WEB.mkv`;
        b.push({
          title: `${show} ${code} - ${name}`,
          status,
          place: status === "filed" ? place : [],
          fields: { show, season, code, aired: `${2002 + s + (show.length % 9)}-${pad((e % 12) + 1)}-0${(e % 8) + 1}`, episode_title: name, runtime: String(b.r.int(24, 62)), quality: "720p", network },
          files: [b.file(path, b.r.int(300, 2_400) * 1_000_000)],
          signals: [{ source: "filename", key: "show", value: show, confidence: 0.9 }],
          tags: [b.node("genre", genre)],
          duplicate: false,
          missing: false,
          placed,
          proposal: status === "proposed" ? { id: b.lib.nextProposalId++, place, confidence: b.confidence() } : null,
          reading: s === 0 && e < 2 ? "read" : undefined,
        });
      }),
    );
  return b.lib;
}

const BOOKS: [string, string | null, [string, number, string][]][] = [
  ["Ursula K. Le Guin", "Earthsea", [["A Wizard of Earthsea", 1968, "epub"], ["The Tombs of Atuan", 1971, "epub"], ["The Farthest Shore", 1972, "mobi"]]],
  ["Ursula K. Le Guin", null, [["The Dispossessed", 1974, "epub"], ["The Left Hand of Darkness", 1969, "pdf"]]],
  ["Terry Pratchett", "Discworld", [["The Colour of Magic", 1983, "epub"], ["The Light Fantastic", 1986, "epub"], ["Equal Rites", 1987, "azw3"], ["Mort", 1987, "epub"]]],
  ["Octavia E. Butler", "Earthseed", [["Parable of the Sower", 1993, "epub"], ["Parable of the Talents", 1998, "epub"]]],
  ["Mary Beard", null, [["SPQR", 2015, "pdf"]]],
  ["Oliver Sacks", null, [["The Man Who Mistook His Wife for a Hat", 1985, "epub"], ["Uncle Tungsten", 2001, "pdf"]]],
];

export function buildBooks(fresh: boolean, seed = 13): MLibrary {
  const b = new Builder("books", seed);
  const genre = b.node("genre", "Fiction");
  for (const [author, series, books] of BOOKS)
    books.forEach(([title, year, ext], i) => {
      const place = [b.node("author", author), ...(series ? [b.node("series", series)] : [])];
      const { status, placed } = b.status(fresh);
      const path = placed ? `${author}/${series ? `${series}/` : ""}${title}.${ext}` : `Downloads/${author} - ${title}.${ext}`;
      b.push({
        title,
        status,
        place: status === "filed" ? place : [],
        fields: { author, year: String(year), ...(series ? { series, series_index: String(i + 1) } : {}) },
        files: [b.file(path, b.r.int(1, 30) * 400_000)],
        signals: [{ source: "opf", key: "author", value: author, confidence: 0.9 }],
        tags: [genre],
        duplicate: false,
        missing: false,
        placed,
        proposal: status === "proposed" ? { id: b.lib.nextProposalId++, place, confidence: b.confidence() } : null,
        reading: i === 0 ? "read" : i === 1 ? "reading" : undefined,
        progress: i === 1 ? 0.4 : undefined,
      });
    });
  return b.lib;
}

/** On a first scan nothing is confirmed yet: nodes only used by suggestions are proposed. */
export function markFreshNodes(lib: MLibrary) {
  const used = new Set<number>();
  for (const it of lib.items) for (const id of it.place) used.add(id);
  for (const n of lib.nodes.values()) if (n.type !== "genre" && !used.has(n.id)) n.status = "proposed";
}

export function emptyLibrary(kind: string): MLibrary {
  return { kind, nodes: new Map(), items: [], nextNodeId: 1, nextProposalId: 1 };
}
