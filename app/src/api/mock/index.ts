// In-memory backend used when the UI runs outside Tauri (npm run dev in a browser).
import type { Backend, Unlisten } from "../backend";
import type {
  HistoryEntry,
  Item,
  ItemProposal,
  ItemSummary,
  LibraryInfo,
  LibrarySettings,
  NodeProposal,
  NodeRef,
  OntologyNode,
  PlanCollision,
  PlanMove,
  PlanPreview,
  PlanProgress,
  PresetInfo,
  RecentLibrary,
  ScanProgress,
} from "../types";
import { buildComics, buildTtrpg, emptyLibrary, fakeHash, markFreshNodes, rng, type MItem, type MLibrary } from "./data";

const delay = (ms = 140) => new Promise((r) => setTimeout(r, ms + Math.random() * 80));

const PRESETS: PresetInfo[] = [
  { id: "comics", label: "Comics", description: "Publisher › Series › Volume" },
  { id: "ttrpg", label: "Tabletop RPGs", description: "Game system › Edition › Category › Product › Files" },
  { id: "books", label: "Books", description: "Author › Series › Book" },
  { id: "custom", label: "Custom", description: "Define your own hierarchy" },
];
const PRESET_SCHEMA: Record<string, { levels: string[]; template: string }> = {
  comics: { levels: ["publisher", "series"], template: "{publisher}/{series}/{series} v{volume:02}.{ext}" },
  ttrpg: { levels: ["system", "edition", "category", "product"], template: "{system}/{edition}/{category}/{product}/{file}" },
  books: { levels: ["author", "series"], template: "{author}/{series?}/{title}.{ext}" },
  custom: { levels: ["category"], template: "{category}/{file}" },
};
const TYPE_LABELS: Record<string, string> = {
  publisher: "Publisher", series: "Series", system: "Game system", edition: "Edition",
  category: "Category", product: "Product", author: "Author", genre: "Genre",
};

const recent: RecentLibrary[] = [
  { root: "D:\\Libraries\\Comics", name: "My Comics", kind: "comics", openedAt: new Date(Date.now() - 36e5 * 3).toISOString(), itemCount: 2003 },
  { root: "D:\\Libraries\\Tabletop RPGs", name: "Tabletop RPGs", kind: "ttrpg", openedAt: new Date(Date.now() - 864e5 * 2).toISOString(), itemCount: 112 },
];

interface Session {
  info: LibraryInfo;
  lib: MLibrary;
  settings: LibrarySettings;
  history: (HistoryEntry & { undo?: { uid: string; paths: string[] }[] })[];
  plan: PlanPreview | null;
}
let session: Session | null = null;
let scanTimer: ReturnType<typeof setInterval> | null = null;
const scanListeners = new Set<(p: ScanProgress) => void>();
const planListeners = new Set<(p: PlanProgress) => void>();

function need(): Session {
  if (!session) throw new Error("No library is open");
  return session;
}

/** Like the real backend: review changes wait until scanning and sorting finish. */
function needIdle(): Session {
  const s = need();
  if (scanTimer) throw new Error("Archivist is still sorting your files. You can make changes as soon as it's done.");
  return s;
}

const HIGH_CONFIDENCE = 0.8;

function openSession(info: LibraryInfo, lib: MLibrary) {
  const seeded = lib.items.length > 0;
  session = {
    info,
    lib,
    plan: null,
    settings: {
      name: info.name,
      kind: info.kind,
      levels: [...info.levels],
      template: info.template,
      fallback: "_Unsorted/{original_path}",
      filingMode: "move",
      ignore: ["**/Scans in progress/**", "**/*.part"],
      providers: [
        { id: "metron", kind: "builtin", label: "Metron", enabled: info.kind === "comics", sends: "Series name and volume number" },
        { id: "openlibrary", kind: "builtin", label: "Open Library", enabled: false, sends: "Title, author and ISBN" },
        { id: "llm-local", kind: "llm", label: "Local AI (Ollama)", enabled: true, endpoint: "http://localhost:11434/v1", model: "qwen2.5:14b", sends: "File name and the first 4,000 characters of text" },
      ],
    },
    history: seeded
      ? [
          { id: "h3", appliedAt: new Date(Date.now() - 864e5 * 1).toISOString(), moves: 48, folders: 6, status: "applied", summary: "Image, Marvel and 2 more" },
          { id: "h2", appliedAt: new Date(Date.now() - 864e5 * 9).toISOString(), moves: 312, folders: 41, status: "applied", summary: "DC Comics, Vertigo and 6 more" },
          { id: "h1", appliedAt: new Date(Date.now() - 864e5 * 30).toISOString(), moves: 1204, folders: 98, status: "undone", summary: "Everything" },
        ]
      : [],
  };
  const r = recent.find((x) => x.root === info.root);
  if (r) r.openedAt = new Date().toISOString();
  else recent.unshift({ root: info.root, name: info.name, kind: info.kind, openedAt: new Date().toISOString() });
}

function ancestors(lib: MLibrary, id: number | null): NodeRef[] {
  const out: NodeRef[] = [];
  let cur = id != null ? lib.nodes.get(id) : undefined;
  while (cur) {
    out.unshift({ id: cur.id, type: cur.type, name: cur.name });
    cur = cur.parentId != null ? lib.nodes.get(cur.parentId) : undefined;
  }
  return out;
}

function summary(lib: MLibrary, it: MItem): ItemSummary {
  return {
    uid: it.uid,
    title: it.title,
    status: it.status,
    path: ancestors(lib, it.leaf),
    fields: it.fields,
    thumb: null,
    fileCount: it.files.length,
    size: it.files.reduce((a, f) => a + f.size, 0),
    duplicate: it.duplicate,
    missing: it.missing,
  };
}

function isUnder(lib: MLibrary, leaf: number | null, nodeId: number) {
  let cur = leaf != null ? lib.nodes.get(leaf) : undefined;
  while (cur) {
    if (cur.id === nodeId) return true;
    cur = cur.parentId != null ? lib.nodes.get(cur.parentId) : undefined;
  }
  return false;
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

function renderTarget(s: Session, it: MItem, file: string): string {
  const path = ancestors(s.lib, it.leaf);
  const vals: Record<string, string> = { ...it.fields };
  for (const n of path) vals[n.type] = n.name;
  const base = file.split("/").pop()!;
  const ext = base.split(".").pop()!;
  if (s.info.kind === "comics") {
    if (it.files[0]?.path !== file) return `${vals.publisher}/${vals.series}/${base}`;
    return `${vals.publisher}/${vals.series}/${vals.series} v${String(vals.volume).padStart(2, "0")}.${ext}`;
  }
  return [...path.map((n) => n.name), base].join("/");
}

function emit<T>(set: Set<(p: T) => void>, p: T) {
  set.forEach((cb) => cb(p));
}

function nodeRefIsNew(s: Session, id: number) {
  return s.lib.nodes.get(id)?.status === "proposed";
}

/** Place an item (accepted, not yet organized on disk) and confirm its path. */
function acceptOne(lib: MLibrary, it: MItem, leaf: number) {
  it.leaf = leaf;
  it.status = "accepted";
  it.placed = false;
  it.proposal = null;
  let cur = lib.nodes.get(leaf);
  while (cur) {
    cur.status = "confirmed";
    cur = cur.parentId != null ? lib.nodes.get(cur.parentId) : undefined;
  }
}

export const mockBackend: Backend = {
  kind: "mock",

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

  async libraryCreate(root, name, kind) {
    await delay(300);
    const schema = PRESET_SCHEMA[kind] ?? PRESET_SCHEMA.custom;
    const info: LibraryInfo = { root, name, kind, ...schema };
    openSession(info, emptyLibrary(kind));
    return info;
  },
  async libraryOpen(root) {
    await delay(250);
    const known = recent.find((r) => r.root === root);
    const kind = known?.kind ?? (/rpg|tabletop/i.test(root) ? "ttrpg" : "comics");
    const schema = PRESET_SCHEMA[kind] ?? PRESET_SCHEMA.custom;
    const info: LibraryInfo = { root, name: known?.name ?? root.split(/[\\/]/).pop() ?? "Library", kind, ...schema };
    openSession(info, kind === "ttrpg" ? buildTtrpg(false) : buildComics(1950, false));
    // Like the app: opening a library checks for changes and sorts anything new.
    setTimeout(() => mockBackend.scanStart().catch(() => undefined), 300);
    return info;
  },
  async libraryClose() {
    // The mock keeps no locks.
  },
  async libraryRecent() {
    await delay(80);
    return [...recent].sort((a, b) => b.openedAt.localeCompare(a.openedAt));
  },
  async libraryStats() {
    await delay(60);
    const { lib } = need();
    let review = 0, unsorted = 0, duplicates = 0, missing = 0, toOrganize = 0, accepted = 0;
    for (const it of lib.items) {
      if (it.status === "proposed") review++;
      if (it.status === "inbox") unsorted++;
      if (it.status === "accepted") accepted++;
      if (it.duplicate) duplicates++;
      if (it.missing) missing++;
      if (it.status === "filed" && !it.placed) toOrganize++;
    }
    return { all: lib.items.length, review, unsorted, duplicates, missing, toOrganize, accepted };
  },

  async scanStart() {
    const s = need();
    if (scanTimer) return;
    const fresh = s.lib.items.length === 0;
    const total = fresh ? (s.info.kind === "ttrpg" ? 240 : 2400) : 5000;
    let done = 0;
    emit(scanListeners, { phase: "walking", done: 0, total, currentPath: null, newItems: 0, needsReview: 0 });
    scanTimer = setInterval(() => {
      done = Math.min(total, done + Math.ceil(total / 60));
      const f = done / total;
      const phase = f < 0.15 ? "walking" : f < 0.6 ? "hashing" : "analyzing";
      const step = phase !== "analyzing" ? undefined : f < 0.75 ? "extracting" : f < 0.8 ? "grouping" : f < 0.97 ? "resolving" : "writing";
      // Analysis counts files while extracting and items while resolving.
      const [d, t] = step === "extracting" ? [Math.round(((f - 0.6) / 0.15) * total), total] : step === "resolving" ? [Math.round(((f - 0.8) / 0.17) * total * 0.9), Math.round(total * 0.9)] : [done, total];
      emit(scanListeners, { phase, step, done: d, total: step === "grouping" || step === "writing" ? 0 : t, currentPath: `Downloads/file_${done}.cbz`, newItems: 0, needsReview: 0 });
      if (done >= total) {
        clearInterval(scanTimer!);
        scanTimer = null;
        let added = 0;
        if (fresh) {
          const lib = s.info.kind === "ttrpg" ? buildTtrpg(true, 23) : s.info.kind === "comics" ? buildComics(1200, true, 31) : buildComics(400, true, 31);
          markFreshNodes(lib);
          s.lib = lib;
          added = lib.items.length;
        } else {
          const r = rng(Date.now() & 0xffff);
          const leaves = s.lib.items.filter((i) => i.leaf != null).slice(0, 400);
          for (let i = 0; i < 12; i++) {
            const src = r.pick(leaves);
            s.lib.items.push({
              ...src,
              uid: `itm_new${Date.now().toString(36)}${i}`,
              status: "proposed",
              placed: false,
              leaf: null,
              duplicate: false,
              missing: false,
              added: s.lib.items.length + 1,
              title: `${src.title} (new scan)`,
              files: src.files.slice(0, 1).map((f) => ({ ...f, hash: fakeHash(r), path: `_Inbox/${f.path.split("/").pop()}` })),
              proposal: { id: s.lib.nextProposalId++, leaf: src.leaf!, confidence: 0.6 + r.next() * 0.38 },
            });
          }
          added = r.chance(0.5) ? 12 : 0;
          if (!added) s.lib.items.splice(-12);
        }
        const needsReview = s.lib.items.filter((i) => i.status === "proposed").length;
        emit(scanListeners, { phase: "done", done: total, total, currentPath: null, newItems: added, needsReview });
      }
    }, 90);
  },
  async scanCancel() {
    if (scanTimer) {
      clearInterval(scanTimer);
      scanTimer = null;
      emit(scanListeners, { phase: "cancelled", done: 0, total: 0, currentPath: null, newItems: 0, needsReview: 0 });
    }
  },
  async onScanProgress(cb): Promise<Unlisten> {
    scanListeners.add(cb);
    return () => scanListeners.delete(cb);
  },

  async itemsQuery(q) {
    await delay(90);
    const s = need();
    const { lib } = s;
    let list = lib.items;
    switch (q.list ?? "all") {
      case "review": list = list.filter((i) => i.status === "proposed"); break;
      case "unsorted": list = list.filter((i) => i.status === "inbox"); break;
      case "duplicates": list = list.filter((i) => i.duplicate); break;
      case "missing": list = list.filter((i) => i.missing); break;
    }
    if (q.nodeId != null) {
      const node = lib.nodes.get(q.nodeId);
      if (node?.type === "genre") list = list.filter((i) => i.tags.includes(q.nodeId!));
      else list = list.filter((i) => isUnder(lib, i.leaf, q.nodeId!));
    }
    if (q.search?.trim()) {
      const terms = q.search.toLowerCase().split(/\s+/).filter(Boolean);
      list = list.filter((i) => {
        const hay = `${i.title} ${Object.values(i.fields).join(" ")} ${i.files[0]?.path ?? ""}`.toLowerCase();
        return terms.every((t) => hay.includes(t));
      });
    }
    const sorted = [...list].sort((a, b) =>
      q.sort === "added" ? b.added - a.added : q.sort === "size" ? b.files[0].size - a.files[0].size : collator.compare(a.title, b.title),
    );
    const offset = q.cursor ? Number(q.cursor) : 0;
    const limit = q.limit ?? 500;
    const page = sorted.slice(offset, offset + limit);
    return {
      items: page.map((i) => summary(lib, i)),
      total: sorted.length,
      nextCursor: offset + limit < sorted.length ? String(offset + limit) : null,
    };
  },
  async itemGet(uid) {
    await delay(70);
    const { lib } = need();
    const it = lib.items.find((i) => i.uid === uid);
    if (!it) throw new Error(`Item ${uid} not found`);
    const item: Item = {
      ...summary(lib, it),
      files: it.files,
      signals: it.signals,
      tags: it.tags.map((id) => lib.nodes.get(id)!).filter(Boolean).map((n) => ({ id: n.id, type: n.type, name: n.name })),
    };
    if (it.status === "proposed" && it.proposal) item.path = ancestors(lib, it.proposal.leaf);
    return item;
  },

  async ontologyTree() {
    await delay(80);
    const s = need();
    const counts = new Map<number, number>();
    for (const it of s.lib.items) {
      for (const t of it.tags) counts.set(t, (counts.get(t) ?? 0) + 1);
      let cur = it.leaf != null ? s.lib.nodes.get(it.leaf) : undefined;
      while (cur) {
        counts.set(cur.id, (counts.get(cur.id) ?? 0) + 1);
        cur = cur.parentId != null ? s.lib.nodes.get(cur.parentId) : undefined;
      }
    }
    const types = [...s.info.levels.map((id) => ({ id, label: TYPE_LABELS[id] ?? id, hierarchical: true })), { id: "genre", label: "Genre", hierarchical: false }];
    const nodes: OntologyNode[] = [...s.lib.nodes.values()].map((n) => ({ ...n, count: counts.get(n.id) ?? 0 }));
    return { types, nodes };
  },
  async nodeCreate(type, name, parentId) {
    await delay();
    const { lib } = needIdle();
    const id = lib.nextNodeId++;
    const node = { id, type, name, parentId, status: "confirmed" as const };
    lib.nodes.set(id, node);
    return { ...node, count: 0 };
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
  async nodeMove(id, parentId) {
    await delay();
    const n = needIdle().lib.nodes.get(id);
    if (n) { n.parentId = parentId; n.status = "confirmed"; }
  },
  async nodeMerge(id, intoId) {
    await delay();
    const { lib } = needIdle();
    const merge = (from: number, into: number) => {
      for (const it of lib.items) {
        if (it.leaf === from) it.leaf = into;
        if (it.proposal?.leaf === from) it.proposal.leaf = into;
      }
      for (const child of [...lib.nodes.values()].filter((n) => n.parentId === from)) {
        // Children with the same name collapse into the existing child.
        const twin = [...lib.nodes.values()].find((n) => n.parentId === into && n.type === child.type && n.name.toLowerCase() === child.name.toLowerCase());
        if (twin) merge(child.id, twin.id);
        else child.parentId = into;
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
    for (const it of lib.items) {
      if (it.proposal && isUnder(lib, it.proposal.leaf, id)) { it.proposal = null; it.status = "inbox"; }
    }
    for (const n of [...lib.nodes.values()]) if (isUnder(lib, n.id, id)) lib.nodes.delete(n.id);
  },

  async proposalsList() {
    await delay(120);
    const s = need();
    const { lib } = s;
    const items: ItemProposal[] = lib.items
      .filter((i) => i.status === "proposed" && i.proposal)
      .map((i) => ({
        id: i.proposal!.id,
        item: { ...summary(lib, i), path: ancestors(lib, i.proposal!.leaf) },
        suggestion: ancestors(lib, i.proposal!.leaf).map((n) => ({ ...n, isNew: nodeRefIsNew(s, n.id) })),
        confidence: i.proposal!.confidence,
        signals: i.signals,
        fileName: i.files[0]?.path.split("/").pop() ?? "",
      }))
      .sort((a, b) => b.confidence - a.confidence);
    const nodes: NodeProposal[] = [...lib.nodes.values()]
      .filter((n) => n.status === "proposed")
      .map((n) => {
        const users = lib.items.filter((i) => i.proposal && isUnder(lib, i.proposal.leaf, n.id));
        const norm = (x: string) => x.toLowerCase().replace(/[^a-z0-9]/g, "").replace(/^the/, "").replace("dungeonsanddragons", "dd");
        const similar = [...lib.nodes.values()]
          .filter((o) => o.id !== n.id && o.type === n.type && o.parentId === n.parentId && o.status === "confirmed" && (norm(o.name) === norm(n.name) || norm(o.name).startsWith(norm(n.name).slice(0, 4))))
          .slice(0, 3)
          .map((o) => ({ id: o.id, type: o.type, name: o.name }));
        return {
          node: { ...n, count: 0, pending: users.length },
          parentPath: ancestors(lib, n.parentId),
          itemCount: users.length,
          examples: users.slice(0, 3).map((u) => u.title),
          similar,
        };
      })
      .filter((n) => n.itemCount > 0)
      .sort((a, b) => Number(b.similar.length > 0) - Number(a.similar.length > 0) || b.itemCount - a.itemCount);
    return { items, nodes };
  },
  async proposalAccept(ids, nodeId) {
    await delay(ids.length > 20 ? 400 : 120);
    const { lib } = needIdle();
    const set = new Set(ids);
    let n = 0;
    for (const it of lib.items) {
      if (it.proposal && set.has(it.proposal.id)) {
        acceptOne(lib, it, nodeId ?? it.proposal.leaf);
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
        acceptOne(lib, it, it.proposal.leaf);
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
      }
    return n;
  },

  async planBuild() {
    await delay(500);
    const s = need();
    const byTarget = new Map<string, { it: MItem; from: string; hash: string; size: number }[]>();
    for (const it of s.lib.items) {
      if (!(it.status === "accepted" || it.status === "filed") || it.placed || it.missing) continue;
      for (const f of it.files) {
        if (f.path.startsWith("Backup/")) continue;
        const to = renderTarget(s, it, f.path);
        const key = to.toLowerCase();
        if (!byTarget.has(key)) byTarget.set(key, []);
        byTarget.get(key)!.push({ it, from: f.path, hash: f.hash, size: f.size });
      }
    }
    const moves: PlanMove[] = [];
    const collisions: PlanCollision[] = [];
    const folders = new Set<string>();
    for (const [, group] of byTarget) {
      const to = renderTarget(s, group[0].it, group[0].from);
      if (group.length > 1) {
        collisions.push({ target: to, sources: group.map((g) => g.from), reason: "same-name" });
        continue;
      }
      const g = group[0];
      moves.push({ itemUid: g.it.uid, hash: g.hash, from: g.from, to, size: g.size });
      folders.add(to.split("/").slice(0, -1).join("/"));
    }
    moves.sort((a, b) => collator.compare(a.to, b.to));
    const plan: PlanPreview = { id: `plan_${Date.now().toString(36)}`, moves, collisions, newFolders: folders.size };
    s.plan = plan;
    return plan;
  },
  async planApply(planId, exclude = []) {
    const s = need();
    if (!s.plan || s.plan.id !== planId) throw new Error("This preview is out of date. Please review it again.");
    const skip = new Set(exclude);
    const moves = s.plan.moves.filter((m) => !skip.has(m.itemUid));
    const total = moves.length;
    const undo = new Map<string, string[]>();
    const step = Math.max(1, Math.ceil(total / 40));
    for (let done = 0; done < total; done += step) {
      await delay(40);
      emit(planListeners, { planId, done, total, current: moves[done].to, phase: "applying" });
    }
    for (const m of moves) {
      const it = s.lib.items.find((i) => i.uid === m.itemUid);
      if (!it) continue;
      if (!undo.has(it.uid)) undo.set(it.uid, it.files.map((f) => f.path));
      it.files = it.files.map((f) => (f.hash === m.hash ? { ...f, path: m.to } : f));
      it.placed = true;
      it.status = "filed";
    }
    emit(planListeners, { planId, done: total, total, current: null, phase: "done" });
    const pubs = new Set(moves.map((m) => m.to.split("/")[0]));
    const names = [...pubs];
    const entry = {
      id: `h_${Date.now().toString(36)}`,
      appliedAt: new Date().toISOString(),
      moves: total,
      folders: s.plan.newFolders,
      status: "applied" as const,
      summary: names.length <= 2 ? names.join(" and ") : `${names.slice(0, 2).join(", ")} and ${names.length - 2} more`,
      undo: [...undo.entries()].map(([uid, paths]) => ({ uid, paths })),
    };
    s.history.unshift(entry);
    s.plan = null;
    const { undo: _u, ...pub } = entry;
    void _u;
    return pub;
  },
  async planUndo(historyId) {
    const s = need();
    const h = s.history.find((x) => x.id === historyId);
    if (!h) throw new Error("Unknown history entry");
    const total = h.moves;
    for (let done = 0; done < total; done += Math.max(1, Math.ceil(total / 30))) {
      await delay(30);
      emit(planListeners, { planId: historyId, done, total, current: null, phase: "undoing" });
    }
    for (const u of h.undo ?? []) {
      const it = s.lib.items.find((i) => i.uid === u.uid);
      if (!it) continue;
      it.files = it.files.map((f, idx) => ({ ...f, path: u.paths[idx] ?? f.path }));
      it.placed = false;
    }
    h.status = "undone";
    emit(planListeners, { planId: historyId, done: total, total, current: null, phase: "done" });
  },
  async onPlanProgress(cb): Promise<Unlisten> {
    planListeners.add(cb);
    return () => planListeners.delete(cb);
  },
  async historyList() {
    await delay(90);
    return need().history.map(({ undo: _u, ...h }) => (void _u, h));
  },

  async settingsGet() {
    await delay(80);
    const s = need();
    return structuredClone(s.settings);
  },
  async settingsSave(settings) {
    await delay(200);
    const s = need();
    s.settings = structuredClone(settings);
    s.info = { ...s.info, name: settings.name, levels: settings.levels, template: settings.template };
    const r = recent.find((x) => x.root === s.info.root);
    if (r) r.name = settings.name;
    return s.info;
  },

  async openPath(path) {
    console.info("[mock] open", path);
  },
  async revealPath(path) {
    console.info("[mock] reveal", path);
  },

  async onMenu() {
    // No native menu in the browser.
    return () => undefined;
  },
};
