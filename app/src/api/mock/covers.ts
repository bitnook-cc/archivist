// Fake cover art for the mock backend: a small SVG per item (stands in for real thumbnails).

function hue(s: string) {
  let h = 0;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 2654435761) >>> 0;
  return (h >>> 7) % 360;
}

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

/** Cover art as a data URL: series-colored artwork with the title on top, like a printed cover. */
export function coverArt(title: string, series: string, kind: string): string {
  const h = hue(series || title);
  const h2 = (h + 40) % 360;
  const words = title.replace(/\s+/g, " ").trim();
  // Two short lines at most.
  const line1 = words.length > 16 ? words.slice(0, words.lastIndexOf(" ", 16) > 4 ? words.lastIndexOf(" ", 16) : 16) : words;
  const line2 = words.slice(line1.length).trim().slice(0, 16);
  const shape =
    kind === "ttrpg"
      ? `<polygon points="128,150 196,270 60,270" fill="hsl(${h2} 70% 70% / .55)"/><circle cx="128" cy="230" r="34" fill="hsl(${h} 40% 92% / .5)"/>`
      : `<circle cx="150" cy="235" r="92" fill="hsl(${h2} 75% 62% / .55)"/><circle cx="92" cy="292" r="48" fill="hsl(${h} 30% 95% / .35)"/>`;
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="256" height="384" viewBox="0 0 256 384">
<defs><linearGradient id="g" x1="0" y1="0" x2="0.4" y2="1"><stop offset="0" stop-color="hsl(${h} 45% 28%)"/><stop offset="1" stop-color="hsl(${h2} 55% 14%)"/></linearGradient></defs>
<rect width="256" height="384" fill="url(#g)"/>${shape}
<rect x="0" y="0" width="256" height="92" fill="hsl(${h} 30% 8% / .35)"/>
<text x="18" y="42" font-family="Georgia, serif" font-size="27" font-weight="700" fill="#fff">${esc(line1)}</text>
${line2 ? `<text x="18" y="74" font-family="Georgia, serif" font-size="27" font-weight="700" fill="#fff">${esc(line2)}</text>` : ""}
<text x="18" y="362" font-family="system-ui, sans-serif" font-size="13" letter-spacing="2" fill="hsl(${h} 30% 90% / .8)">${esc((series || "").toUpperCase().slice(0, 26))}</text>
</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}
