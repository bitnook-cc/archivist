// Demo books for the reader in the browser mock: generated comic pages, pre-drawn PDF pages and a
// tiny EPUB, so `npm run dev` shows every reader without the app.
import type { ReadKind } from "../types";

const svgUrl = (svg: string) => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;

function hue(s: string) {
  let h = 0;
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) >>> 0;
  return h % 360;
}

const esc = (s: string) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);

/** A comic page: a cover first, then panel layouts, numbered. 800 × 1200. */
export function demoComicPage(title: string, n: number, total: number): string {
  const h = hue(title);
  if (n === 0) {
    return svgUrl(`<svg xmlns="http://www.w3.org/2000/svg" width="800" height="1200" viewBox="0 0 800 1200">
      <defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="hsl(${h},55%,42%)"/><stop offset="1" stop-color="hsl(${(h + 40) % 360},50%,22%)"/></linearGradient></defs>
      <rect width="800" height="1200" fill="url(#g)"/>
      <circle cx="400" cy="640" r="230" fill="hsl(${(h + 180) % 360},60%,70%)" opacity="0.85"/>
      <text x="400" y="190" font-family="Georgia,serif" font-size="74" font-weight="700" fill="#fff" text-anchor="middle">${esc(title)}</text>
      <text x="400" y="1110" font-family="Helvetica,Arial,sans-serif" font-size="34" fill="#fff" opacity="0.8" text-anchor="middle">A demo comic · ${total} pages</text>
    </svg>`);
  }
  const layouts = [
    [[40, 40, 720, 520], [40, 600, 340, 560], [420, 600, 340, 560]],
    [[40, 40, 340, 360], [420, 40, 340, 360], [40, 440, 720, 320], [40, 800, 720, 360]],
    [[40, 40, 720, 1120]],
    [[40, 40, 450, 540], [530, 40, 230, 540], [40, 620, 230, 540], [310, 620, 450, 540]],
  ];
  const panels = layouts[n % layouts.length]
    .map(([x, y, w, ph], i) => {
      const l = 70 + ((n * 7 + i * 11) % 20);
      return `<rect x="${x}" y="${y}" width="${w}" height="${ph}" rx="6" fill="hsl(${(h + i * 25) % 360},35%,${l}%)" stroke="#222" stroke-width="6"/>
        <circle cx="${x + w * 0.5}" cy="${y + ph * 0.55}" r="${Math.min(w, ph) * 0.18}" fill="hsl(${(h + 200) % 360},40%,45%)"/>
        <rect x="${x + 18}" y="${y + 18}" width="${Math.min(260, w - 36)}" height="56" rx="28" fill="#fff" stroke="#222" stroke-width="3"/>`;
    })
    .join("");
  return svgUrl(`<svg xmlns="http://www.w3.org/2000/svg" width="800" height="1200" viewBox="0 0 800 1200">
    <rect width="800" height="1200" fill="#fbfaf6"/>${panels}
    <text x="760" y="1190" font-family="Helvetica,Arial,sans-serif" font-size="22" fill="#555" text-anchor="end">${n + 1}</text>
  </svg>`);
}

/** A PDF page as the helper would draw it: a page of text (A4 proportions), numbered. */
export function demoPdfPage(title: string, n: number): string {
  const lines: string[] = [];
  let y = n === 0 ? 300 : 120;
  for (let i = 0; y < 760; i++, y += 16) {
    const w = 380 + ((n * 13 + i * 29) % 90);
    if (i % 9 === 8) {
      y += 10;
      continue;
    }
    lines.push(`<rect x="90" y="${y}" width="${w}" height="7" rx="2" fill="#c9c8c3"/>`);
  }
  const head =
    n === 0
      ? `<text x="297" y="190" font-family="Georgia,serif" font-size="34" font-weight="700" fill="#222" text-anchor="middle">${esc(title)}</text>
         <text x="297" y="232" font-family="Georgia,serif" font-size="16" fill="#666" text-anchor="middle">A demo document</text>`
      : `<text x="90" y="92" font-family="Georgia,serif" font-size="20" font-weight="700" fill="#333">Chapter ${Math.ceil(n / 3)}</text>`;
  return svgUrl(`<svg xmlns="http://www.w3.org/2000/svg" width="595" height="842" viewBox="0 0 595 842">
    <rect width="595" height="842" fill="#fff"/>${head}${lines.join("")}
    <text x="297" y="815" font-family="Helvetica,Arial,sans-serif" font-size="11" fill="#888" text-anchor="middle">${n + 1}</text>
  </svg>`);
}

/** The text lines (grey bars) of a demo PDF page: `[x, y, width]` in points. */
function demoLines(n: number): [number, number, number][] {
  const lines: [number, number, number][] = [];
  let y = n === 0 ? 300 : 120;
  for (let i = 0; y < 760; i++, y += 16) {
    if (i % 9 === 8) {
      y += 10;
      continue;
    }
    lines.push([90, y, 380 + ((n * 13 + i * 29) % 90)]);
  }
  return lines;
}

/**
 * `reader_find` on a demo PDF page: each term is "found" on one to three of the page's lines (where
 * depends on the term and the page), as the helper would answer. A term containing "xyz" is found
 * nowhere, to show the snippet banner.
 */
export function demoPdfFind(title: string, page: number, terms: string[]) {
  void title;
  const lines = demoLines(page);
  const matches: { term: number; rects: [number, number, number, number][] }[] = [];
  terms.forEach((term, t) => {
    if (!term.trim() || /xyz/i.test(term)) return;
    const h = hue(`${term}:${page}`) + 7;
    for (let k = 0; k < 1 + (h % 3); k++) {
      const [x0, y, w] = lines[(h + k * 7) % lines.length];
      const width = Math.min(w - 10, 30 + term.length * 6);
      const x = x0 + ((h * (k + 1) * 37) % Math.max(1, w - width));
      matches.push({ term: t, rects: [[x / 595, (y - 3) / 842, (x + width) / 595, (y + 10) / 842]] });
    }
  });
  matches.sort((a, b) => a.rects[0][1] - b.rects[0][1] || a.rects[0][0] - b.rects[0][0]);
  return { matches, truncated: false };
}

// ---- A tiny EPUB, built as a ZIP of stored entries ------------------------------------------

const crcTable = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

function crc32(bytes: Uint8Array) {
  let c = 0xffffffff;
  for (const b of bytes) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/** A ZIP of stored (uncompressed) files, in order. */
/**
 * `reader_outline` of a demo PDF: the title page, then "Chapter k" where each chapter's heading is
 * drawn (pages 1, 4, 7, …), each with a section on its second page, and one bookmark pointing nowhere.
 */
export function demoPdfOutline(pages: number): { title: string; depth: number; page: number | null }[] {
  const out: { title: string; depth: number; page: number | null }[] = [{ title: "Title page", depth: 0, page: 0 }];
  for (let n = 1; n < pages; n += 3) {
    const k = Math.ceil(n / 3);
    out.push({ title: `Chapter ${k}`, depth: 0, page: n });
    if (n + 1 < pages) out.push({ title: `Rules of chapter ${k}`, depth: 1, page: n + 1 });
  }
  out.push({ title: "Online resources", depth: 0, page: null });
  return out;
}

export function storedZip(files: [string, string][]): Uint8Array {
  const enc = new TextEncoder();
  const parts: Uint8Array[] = [];
  const central: Uint8Array[] = [];
  let offset = 0;
  for (const [name, text] of files) {
    const nameBytes = enc.encode(name);
    const data = enc.encode(text);
    const crc = crc32(data);
    const local = new DataView(new ArrayBuffer(30));
    local.setUint32(0, 0x04034b50, true);
    local.setUint16(4, 20, true);
    local.setUint32(14, crc, true);
    local.setUint32(18, data.length, true);
    local.setUint32(22, data.length, true);
    local.setUint16(26, nameBytes.length, true);
    parts.push(new Uint8Array(local.buffer), nameBytes, data);
    const dir = new DataView(new ArrayBuffer(46));
    dir.setUint32(0, 0x02014b50, true);
    dir.setUint16(4, 20, true);
    dir.setUint16(6, 20, true);
    dir.setUint32(16, crc, true);
    dir.setUint32(20, data.length, true);
    dir.setUint32(24, data.length, true);
    dir.setUint16(28, nameBytes.length, true);
    dir.setUint32(42, offset, true);
    central.push(new Uint8Array(dir.buffer), nameBytes);
    offset += 30 + nameBytes.length + data.length;
  }
  const dirSize = central.reduce((a, p) => a + p.length, 0);
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, 0x06054b50, true);
  end.setUint16(8, files.length, true);
  end.setUint16(10, files.length, true);
  end.setUint32(12, dirSize, true);
  end.setUint32(16, offset, true);
  const all = [...parts, ...central, new Uint8Array(end.buffer)];
  const out = new Uint8Array(all.reduce((a, p) => a + p.length, 0));
  let at = 0;
  for (const p of all) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

const PARAS = [
  "The library was quiet in the way only old rooms are quiet: not empty, but listening. Mira set her lamp on the table and opened the first box.",
  "Inside were comics, hundreds of them, each in a sleeve gone soft with age. Someone had sorted them once, by publisher and by year, and then someone else had given up.",
  "She began with the spines she could read. A name, a number, a date. Each one went into its place, and the shelf grew a little calmer with every book.",
  "By the third hour the rain had started. It drummed on the skylight, steady and patient, and she found she did not mind it at all.",
  "There is a particular pleasure in a thing put right. Not a loud pleasure; a quiet one, the kind that stays with you on the walk home.",
];

function chapter(n: number, title: string, withScript = false) {
  const body = Array.from({ length: 9 }, (_, i) => `<p>${PARAS[(i + n) % PARAS.length]}</p>`).join("\n");
  // The script must never run: the reader strips scripts and the app's CSP blocks them.
  const script = withScript ? `<script>document.body.insertAdjacentHTML('afterbegin', '<p id="ran">Scripts ran in this book!</p>')</script>` : "";
  return `<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" lang="en">
<head><title>${title}</title><link rel="stylesheet" href="style.css"/></head>
<body><section epub:type="chapter"><h1>${title}</h1>
${body}
${script}
</section></body></html>`;
}

/** A three-chapter EPUB 3 (one chapter carries a script, which must not run). */
export function demoEpub(title: string): Uint8Array {
  const chapters = ["The First Box", "Rain on the Skylight", "A Thing Put Right"];
  // The chapter with the script declares a type with a parameter, which foliate hands over
  // unparsed (as a Blob): the reader must clean it all the same (F10).
  const manifest = chapters
    .map((_, i) => `<item id="c${i + 1}" href="c${i + 1}.xhtml" media-type="application/xhtml+xml${i === 1 ? ";charset=utf-8" : ""}"/>`)
    .join("");
  const spine = chapters.map((_, i) => `<itemref idref="c${i + 1}"/>`).join("");
  const nav = chapters.map((c, i) => `<li><a href="c${i + 1}.xhtml">${c}</a></li>`).join("");
  return storedZip([
    ["mimetype", "application/epub+zip"],
    [
      "META-INF/container.xml",
      `<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>`,
    ],
    [
      "OEBPS/content.opf",
      `<?xml version="1.0" encoding="utf-8"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">demo-${hue(title)}</dc:identifier><dc:title>${esc(title)}</dc:title><dc:language>en</dc:language><meta property="dcterms:modified">2026-01-01T00:00:00Z</meta></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="css" href="style.css" media-type="text/css"/>${manifest}</manifest><spine>${spine}</spine></package>`,
    ],
    [
      "OEBPS/nav.xhtml",
      `<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Contents</title></head><body><nav epub:type="toc"><h1>Contents</h1><ol>${nav}</ol></nav></body></html>`,
    ],
    ["OEBPS/style.css", "h1 { font-size: 1.6em; margin: 1.2em 0 0.8em; } p { text-indent: 1.4em; margin: 0 0 0.4em; }"],
    ...chapters.map((c, i): [string, string] => [`OEBPS/c${i + 1}.xhtml`, chapter(i, c, i === 1)]),
  ]);
}

/** The reader an item's file opens in, by its name. */
export function kindOf(path: string): ReadKind | null {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  if (["cbz", "cbr", "cb7"].includes(ext)) return "comic";
  if (ext === "pdf") return "pdf";
  if (ext === "epub") return "epub";
  if (["png", "jpg", "jpeg", "gif", "webp"].includes(ext)) return "image";
  return null;
}
