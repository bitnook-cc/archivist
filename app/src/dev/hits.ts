// Development only: open a search hit from the browser console, without going through the
// "Inside books" search (to try a particular file or position). `npm run dev`, open a library,
// then in the console:
//
//   const hits = await archivist.sampleHits()   // a supplement PDF, a main PDF, an EPUB
//   archivist.openHit(hits[0])
//   archivist.openHit({ hash: "b3:…", at: { page: 3 }, highlight: ["grapple"], snippet: "…a grapple…" })
//
// With the mock backend a term containing "xyz" is found nowhere (the snippet banner shows), and
// `?demo=newer` opens every hit as "the newer version of this file".
import { api, type ContentAt, type Item } from "../api";
import { useReader, type ContentTarget } from "../state/reader";

export interface SampleHit extends ContentTarget {
  /** What the hit is, for the console. */
  label: string;
}

/** Hits to try in the open library: a supplement PDF (not the item's main file), a main PDF and an EPUB. */
export async function sampleHits(): Promise<SampleHit[]> {
  const page = await api.itemsQuery({ list: "all", limit: 1000 });
  const readable = page.items.filter((i) => i.readKind === "pdf" || i.readKind === "epub").slice(0, 300);
  const out: SampleHit[] = [];
  const want = new Set(["supplement", "pdf", "epub"]);
  for (const summary of readable) {
    if (!want.size) break;
    const item: Item = await api.itemGet(summary.uid);
    for (const f of item.files) {
      if (f.state !== "present" || !f.hash) continue;
      const pdf = /\.pdf$/i.test(f.path);
      const epub = /\.epub$/i.test(f.path);
      const at: ContentAt = epub ? { spine: 1, offset: 600 } : { page: 3 };
      if (pdf && f.role !== "main" && !f.preferred && want.delete("supplement")) {
        out.push({ label: `Supplement of ${item.title}: ${f.path}`, hash: f.hash, at, highlight: ["map", "handout"], snippet: "…the maps and handouts for the adventure…" });
      } else if (pdf && (f.role === "main" || f.preferred) && want.delete("pdf")) {
        out.push({ label: `${item.title}: ${f.path}`, hash: f.hash, at, highlight: ["attack", "grapple"], snippet: "…you can use the Attack action to make a special melee attack, a grapple…" });
      } else if (epub && want.delete("epub")) {
        out.push({ label: `${item.title}: ${f.path}`, hash: f.hash, at, highlight: ["rain", "skylight"], snippet: "…the rain had started. It drummed on the skylight…" });
      }
    }
  }
  return out;
}

/** Open a hit as the search results will. */
export function openHit(hit: ContentTarget & { label?: string }) {
  const { label, ...content } = hit;
  useReader.getState().openContent(content, label);
}

/** Put `archivist.sampleHits()` and `archivist.openHit()` on `window` (dev builds only). */
export function installDevHits() {
  (window as unknown as { archivist?: object }).archivist = { sampleHits, openHit };
}
