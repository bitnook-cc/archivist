// Search inside files in the mock backend: a plausible estimate from the library's PDFs and
// eBooks, a simulated background pass (about 6 seconds) after each scan while it is on, the
// one-time prompt, and a few indexes of other libraries in "Space on this computer".
import type { Backend, Unlisten } from "../backend";
import type { FileEntry, IndexEntry, IndexList, IndexOverview, IndexProgress, LibraryInfo } from "../types";

/** What the mock backend tells this module about the open library. */
export interface IndexContext {
  info(): LibraryInfo | null;
  files(): FileEntry[];
  /** What runs in the app right now (scan, organize, look-up), if anything. */
  busy(): IndexProgress["heldBy"];
}

const BYTES_PER_PAGE = 4_400;
const PAGES_PER_MINUTE = 6_000;
const PDF_BYTES_PER_PAGE = 300_000;
const EPUB_BYTES_PER_PAGE = 3_000;
const DAY = 864e5;

interface IndexState {
  enabled: boolean;
  promptDismissed: boolean;
  exists: boolean;
  pagesDone: number;
  /** Files read, of `pagesDone`. */
  filesDone: number;
}

const states = new Map<string, IndexState>();
const state = (root: string): IndexState => {
  let s = states.get(root);
  if (!s) states.set(root, (s = { enabled: false, promptDismissed: false, exists: false, pagesDone: 0, filesDone: 0 }));
  return s;
};

/** Indexes of libraries that aren't open (one whose folder is gone). */
const others: IndexEntry[] = [
  { folder: "6f1c0e2a-novels", name: "Novels", root: "D:\\Libraries\\Novels", rootExists: true, enabled: true, bytes: 23_400_000, lastOpened: new Date(Date.now() - 6 * DAY).toISOString(), current: false },
  { folder: "9b77d3c4-rulebooks", name: "Old Rulebooks", root: "E:\\Old drive\\Rulebooks", rootExists: false, enabled: true, bytes: 48_100_000, lastOpened: new Date(Date.now() - 41 * DAY).toISOString(), current: false },
];

const textFiles = (files: FileEntry[]) => files.filter((f) => f.state === "present" && (f.mediaType === "application/pdf" || f.mediaType === "application/epub+zip"));
const pagesOf = (f: FileEntry) =>
  f.mediaType === "application/pdf" ? Math.min(1_500, Math.max(1, Math.ceil(f.size / PDF_BYTES_PER_PAGE))) : Math.min(1_500, Math.max(1, Math.ceil(f.size / EPUB_BYTES_PER_PAGE)));

export function createIndexMock(ctx: IndexContext) {
  const listeners = new Set<(p: IndexProgress) => void>();
  let timer: ReturnType<typeof setInterval> | null = null;
  let last: IndexProgress | null = null;
  let paused = false;
  let session: number | null = null;

  const need = () => {
    const info = ctx.info();
    if (!info) throw new Error("No library is open");
    return info;
  };
  const totals = () => {
    const files = textFiles(ctx.files());
    return { files: files.length, pages: files.reduce((a, f) => a + pagesOf(f), 0), online: ctx.files().filter((f) => f.state === "pending" && /pdf|epub/.test(f.mediaType)).length };
  };
  const emit = (p: Omit<IndexProgress, "session" | "paused">) => {
    const event: IndexProgress = { ...p, session, paused };
    last = ["done", "error"].includes(event.phase) ? null : event;
    listeners.forEach((cb) => cb(event));
  };
  const stop = () => {
    if (timer) clearInterval(timer);
    timer = null;
    last = null;
  };
  const base = (s: IndexState, total: number) => ({ pagesDone: s.pagesDone, pagesTotal: Math.max(total, s.pagesDone), filesDone: 0, filesTotal: 0, heldBy: null, waiting: 0, noRenderer: false, error: null });

  /** A pass: reads the pages that are left, in steps, pausing like the app. */
  function start() {
    const info = ctx.info();
    if (!info || timer) return;
    const s = state(info.root);
    if (!s.enabled) return;
    s.exists = true;
    session = info.session ?? null;
    const t = totals();
    const step = Math.max(40, Math.ceil(t.pages / 20));
    emit({ ...base(s, t.pages), phase: "checking" });
    timer = setInterval(() => {
      if (ctx.info()?.root !== info.root) return stop();
      const held = ctx.busy();
      if (paused || held) {
        emit({ ...base(s, t.pages), phase: "paused", heldBy: held });
        return;
      }
      if (s.pagesDone >= t.pages) {
        stop();
        s.filesDone = t.files;
        emit({ ...base(s, t.pages), phase: "done", filesDone: t.files, filesTotal: t.files, waiting: t.online });
        return;
      }
      s.pagesDone = Math.min(t.pages, s.pagesDone + step);
      const filesDone = Math.round((s.pagesDone / Math.max(1, t.pages)) * t.files);
      emit({ ...base(s, t.pages), phase: "reading", filesDone, filesTotal: t.files });
    }, 300);
  }

  function overview(): IndexOverview {
    const info = need();
    const s = state(info.root);
    const t = totals();
    const kind = info.kind;
    const eligible = kind === "comics" || kind === "movies" || kind === "tv" ? false : kind === "ttrpg" || kind === "books" ? t.files > 0 : t.files >= 20 || t.pages >= 2_000;
    const bytes = s.exists ? s.pagesDone * 3_900 + 120_000 : 0;
    return {
      enabled: s.enabled,
      prompt: eligible && !s.enabled && !s.promptDismissed,
      promptDismissed: s.promptDismissed,
      exists: s.exists,
      copyOf: null,
      estimate: { files: t.files, pages: t.pages, bytes: t.pages * BYTES_PER_PAGE, minutes: t.pages ? Math.max(1, Math.ceil(t.pages / PAGES_PER_MINUTE)) : 0, measured: false },
      pagesDone: Math.min(s.pagesDone, t.pages),
      pagesTotal: t.pages,
      filesWaiting: Math.max(0, t.files - s.filesDone),
      onlineOnlyWaiting: t.online,
      looksScanned: s.exists && t.files > 8 ? 2 : 0,
      bytes,
      totalBytes: bytes + others.reduce((a, e) => a + e.bytes, 0),
      noRenderer: false,
      paused,
      progress: last,
    };
  }

  const methods: Pick<
    Backend,
    | "indexOverview"
    | "indexSetEnabled"
    | "indexDismissPrompt"
    | "indexPause"
    | "indexStatus"
    | "onIndexProgress"
    | "indexPurgeUnused"
    | "indexesList"
    | "indexesDelete"
    | "indexForRoot"
    | "indexDeleteForRoot"
  > = {
    async indexOverview() {
      return overview();
    },
    async indexSetEnabled(on, deleteIndex) {
      const info = need();
      const s = state(info.root);
      if (on) {
        s.enabled = true;
        s.promptDismissed = true;
        paused = false;
        start();
      } else {
        stop();
        s.enabled = false;
        if (deleteIndex) Object.assign(s, { exists: false, pagesDone: 0, filesDone: 0 });
      }
      return overview();
    },
    async indexDismissPrompt() {
      state(need().root).promptDismissed = true;
    },
    async indexPause(p) {
      paused = p;
    },
    async indexStatus() {
      return last;
    },
    async onIndexProgress(cb): Promise<Unlisten> {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    async indexPurgeUnused() {
      return state(need().root).exists ? 3 : 0;
    },
    async indexesList(): Promise<IndexList> {
      const info = ctx.info();
      const list = [...others];
      if (info && state(info.root).exists) {
        const s = state(info.root);
        list.unshift({ folder: `current-${info.session}`, name: info.name, root: info.root, rootExists: true, enabled: s.enabled, bytes: s.pagesDone * 3_900 + 120_000, lastOpened: new Date().toISOString(), current: true });
      }
      list.sort((a, b) => b.bytes - a.bytes);
      return { totalBytes: list.reduce((a, e) => a + e.bytes, 0), indexes: list };
    },
    async indexesDelete(folder) {
      const info = ctx.info();
      let deleted = 0;
      let bytes = 0;
      for (const e of await methods.indexesList().then((l) => l.indexes)) {
        if (folder && e.folder !== folder) continue;
        deleted++;
        bytes += e.bytes;
        if (e.current && info) {
          stop();
          Object.assign(state(info.root), { enabled: false, exists: false, pagesDone: 0, filesDone: 0 });
        } else {
          others.splice(others.findIndex((o) => o.folder === e.folder), 1);
        }
      }
      return { deleted, bytes, busy: 0 };
    },
    async indexForRoot(root) {
      const s = states.get(root);
      if (s?.exists) return { folder: `lib-${root}`, name: null, root, rootExists: true, enabled: s.enabled, bytes: s.pagesDone * 3_900 + 120_000, lastOpened: null, current: false };
      return others.find((o) => o.root === root) ?? null;
    },
    async indexDeleteForRoot(root) {
      const s = states.get(root);
      if (s?.exists) {
        const bytes = s.pagesDone * 3_900 + 120_000;
        Object.assign(s, { enabled: false, exists: false, pagesDone: 0, filesDone: 0 });
        return bytes;
      }
      const i = others.findIndex((o) => o.root === root);
      if (i < 0) return 0;
      return others.splice(i, 1)[0].bytes;
    },
  };

  return {
    methods,
    /** After every scan (and when a library opens without one): a pass when it is on. */
    afterScan: start,
    /** The library was closed: the pass stops, no more events. */
    close: () => {
      stop();
      paused = false;
    },
  };
}

/** The Manga library in the demo recent list has an index although its drive is gone. */
others.push({ folder: "c0ffee00-manga", name: "Manga", root: "E:\\Old drive\\Manga", rootExists: false, enabled: false, bytes: 3_200_000, lastOpened: new Date(Date.now() - 20 * DAY).toISOString(), current: false });
