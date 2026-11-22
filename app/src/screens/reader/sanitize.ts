// Book documents are untrusted. The app's CSP already refuses scripts that aren't the app's own
// (EPUB pages are blob: documents, which inherit it), so this is the second lock: before any
// resource of the book is handed to the renderer, anything that could run code or reach the
// network is taken out (F10).
//
// - Every resource goes through `transformResource`, whatever its declared type: the type is
//   normalised (lower-case, no parameters) and anything a browser would show as a document
//   (HTML, XHTML, SVG, any XML) is cleaned, whether foliate hands it over as text or as a Blob.
// - Cleaning builds a new document from an allow-list of elements and attributes instead of
//   editing the parsed one in place, and the result is always XML (XHTML or SVG): an XML parser
//   reads exactly what the sanitiser saw, so there are no re-parsing surprises (`<noscript>`,
//   raw-text elements, namespace switches).
// - Stylesheets, `<style>` elements and `style=` attributes all go through `cleanCss`.
// - Anything else that isn't a known-safe media type is handed over as plain text.

const XHTML = "http://www.w3.org/1999/xhtml";
const SVG = "http://www.w3.org/2000/svg";
const MATHML = "http://www.w3.org/1998/Math/MathML";
const XLINK = "http://www.w3.org/1999/xlink";
const XMLNS = "http://www.w3.org/2000/xmlns/";

/** HTML elements a book may use. Unknown ones are unwrapped (their content stays). */
const HTML_KEEP = new Set(
  (
    "a abbr acronym address area article aside audio b bdi bdo big blockquote body br caption center cite code col " +
    "colgroup data dd del details dfn div dl dt em figcaption figure font footer h1 h2 h3 h4 h5 h6 head header " +
    "hgroup hr html i img ins kbd label legend li link main map mark meta nav nobr ol optgroup option p picture pre " +
    "q rb rp rt rtc ruby s samp section small source span strike strong style sub summary sup table tbody td tfoot " +
    "th thead time title tr track tt u ul var video wbr fieldset caption figure dialog"
  ).split(" "),
);
/** HTML elements that are removed with everything inside them. */
const HTML_DROP = new Set(
  (
    "script noscript template iframe frame frameset object embed applet param form input button select textarea " +
    "base portal xmp plaintext noembed noframes listing math svg canvas slot isindex keygen"
  ).split(" "),
);
const SVG_KEEP = new Set(
  (
    "svg g defs symbol use image path rect circle ellipse line polyline polygon text tspan textPath title desc " +
    "linearGradient radialGradient stop pattern clipPath mask marker filter switch view a style " +
    "feBlend feColorMatrix feComponentTransfer feComposite feConvolveMatrix feDiffuseLighting feDisplacementMap " +
    "feDistantLight feDropShadow feFlood feFuncA feFuncB feFuncG feFuncR feGaussianBlur feImage feMerge " +
    "feMergeNode feMorphology feOffset fePointLight feSpecularLighting feSpotLight feTile feTurbulence " +
    "animate animateTransform animateMotion set mpath"
  ).split(" "),
);
const MATHML_KEEP = new Set(
  (
    "math maction annotation menclose merror mfenced mfrac mi mmultiscripts mn mo mover mpadded mphantom mprescripts " +
    "mroot mrow ms mspace msqrt mstyle msub msubsup msup mtable mtd mtext mtr munder munderover none semantics"
  ).split(" "),
);
/** Attributes that may point somewhere. */
const URL_ATTRS = new Set([
  "src", "href", "poster", "data", "background", "cite", "longdesc", "srcset", "lowsrc", "dynsrc", "manifest",
  "icon", "usemap", "codebase", "archive", "profile",
]);
/** Attributes that are never kept. */
const DROP_ATTRS = new Set(["srcdoc", "formaction", "action", "http-equiv", "ping", "target", "is", "base", "nonce"]);
/** An attribute name that is well-formed in XML. */
const XML_NAME = /^[A-Za-z_][\w.-]*(:[A-Za-z_][\w.-]*)?$/;
/** Characters XML can't carry. */
// eslint-disable-next-line no-control-regex
const XML_INVALID = /[\u0000-\u0008\u000B\u000C\u000E-\u001F\uFFFE\uFFFF]/g;

/** A media type without parameters, in lower case (`TEXT/HTML; charset=x` → `text/html`). */
export function mediaType(type: string): string {
  return type.split(";")[0].trim().toLowerCase();
}

type Kind = "html" | "xhtml" | "svg" | "xml" | "css" | "safe" | "other";

/** What a resource of this (normalised) media type is to a browser. */
export function kindOf(mt: string): Kind {
  if (mt === "text/html") return "html";
  if (mt === "application/xhtml+xml") return "xhtml";
  if (mt === "image/svg+xml") return "svg";
  if (mt === "text/css") return "css";
  if (mt.endsWith("/xml") || mt.endsWith("+xml") || mt.includes("html") || mt === "text/xsl") return "xml";
  if (/^(image|audio|video|font)\//.test(mt) || mt === "text/plain") return "safe";
  if (/^application\/(font-|x-font|vnd\.ms-opentype|octet-stream$|ogg$|mp4$|pdf$)/.test(mt)) return "safe";
  return "other";
}

/** Normalise a URL the way a browser does before reading its scheme. */
function normaliseUrl(url: string): string {
  // eslint-disable-next-line no-control-regex
  return url.replace(/[\t\n\r]/g, "").replace(/^[\u0000-\u0020]+|[\u0000-\u0020]+$/g, "").toLowerCase();
}

/** Whether a URL leaves the book (anything with a scheme other than the renderer's own blob:, or a raster data: image). */
export function isOutside(url: string): boolean {
  const u = normaliseUrl(url);
  if (u.startsWith("blob:") || u.startsWith("#")) return false;
  if (/^data:image\/(png|jpe?g|gif|webp|avif|bmp)[;,]/.test(u)) return false;
  // A scheme is letters followed by ':' before any '/', '?' or '#'.
  return /^[a-z][a-z0-9+.-]*:/.test(u) || u.startsWith("//") || u.startsWith("\\\\") || u.startsWith("/\\") || u.startsWith("\\/");
}

/** CSS escapes (`\68 ttps`) as the characters they stand for. */
function unescapeCss(s: string): string {
  return s
    .replace(/\\([0-9a-fA-F]{1,6})\s?/g, (_, hex: string) => {
      const code = parseInt(hex, 16);
      return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : "";
    })
    .replace(/\\(.)/g, "$1");
}

/** CSS that fetches from outside the book (`@import url(https://…)`, `url(https://…)`, `image-set("https://…")`) loses those parts. */
export function cleanCss(css: string): string {
  return (
    css
      // `expression()` (old IE) and `-moz-binding`/`behavior` never belong in a book.
      .replace(/(-moz-binding|behavior)\s*:[^;}]*/gi, "")
      .replace(/expression\s*\(/gi, "none(")
      .replace(/@import\s+(url\()?\s*["']?([^"')\s;]+)["']?\s*\)?[^;]*;?/gi, (m, _u, url: string) => (isOutside(unescapeCss(url)) ? "" : m))
      .replace(/url\(\s*(["']?)((?:\\.|[^"'\\)])*)\1\s*\)/gi, (m, _q, url: string) => (isOutside(unescapeCss(url)) ? "none" : m))
      .replace(/image-set\(([^)]*)\)/gi, (m, inner: string) => {
        const strings = inner.match(/(["'])((?:\\.|(?!\1).)*)\1/g) ?? [];
        return strings.some((s) => isOutside(unescapeCss(s.slice(1, -1)))) ? "none" : m;
      })
  );
}

/** Keep a stylesheet from closing the element it sits in when the document is read again. */
function cssText(css: string): string {
  return cleanCss(css).replace(/<\//g, "<\\/");
}

function urlsOf(name: string, value: string): string[] {
  if (name === "srcset") return value.split(",").map((s) => s.trim().split(/\s+/)[0]).filter(Boolean);
  return [value];
}

/** The cleaned value of an attribute, or `null` to leave it out. */
function cleanAttr(el: Element, attr: Attr): string | null {
  if (attr.namespaceURI === XMLNS || attr.name === "xmlns" || attr.name.startsWith("xmlns:")) return null;
  if (!XML_NAME.test(attr.name)) return null;
  const name = attr.localName.toLowerCase();
  if (name.startsWith("on") || DROP_ATTRS.has(name)) return null;
  if (name === "base" && attr.prefix === "xml") return null;
  const value = attr.value.replace(XML_INVALID, "");
  if (name === "style") return cleanCss(value);
  if (URL_ATTRS.has(name) || attr.namespaceURI === XLINK) {
    if (urlsOf(name, value).some(isOutside)) return null;
  }
  // SVG animation that would set a link or a handler.
  if (el.namespaceURI === SVG && name === "attributename" && /href|^on/i.test(value)) return null;
  if (el.namespaceURI === SVG && ["values", "to", "from", "by"].includes(name) && value.split(";").some(isOutside)) return null;
  return value;
}

type Verdict = "keep" | "unwrap" | "drop";

function verdict(el: Element, xml: boolean): Verdict {
  const ns = el.namespaceURI;
  const name = el.localName;
  if (ns === XHTML) {
    const lower = name.toLowerCase();
    if (HTML_DROP.has(lower)) return "drop";
    if (lower === "meta") return el.hasAttribute("http-equiv") ? "drop" : "keep";
    if (lower === "link") {
      const rel = (el.getAttribute("rel") ?? "").toLowerCase().split(/\s+/);
      const href = el.getAttribute("href") ?? "";
      return rel.includes("stylesheet") && href && !isOutside(href) ? "keep" : "drop";
    }
    return HTML_KEEP.has(lower) ? "keep" : "unwrap";
  }
  if (ns === SVG) {
    if (name === "animate" || name === "set") {
      const target = el.getAttribute("attributeName") ?? "";
      if (/href|^on/i.test(target)) return "drop";
    }
    if (name === "foreignObject") return "keep";
    return SVG_KEEP.has(name) ? "keep" : "drop";
  }
  if (ns === MATHML) return MATHML_KEEP.has(name) ? "keep" : "unwrap";
  // Elements of other vocabularies (`epub:switch`, …) do nothing on their own; only XML documents have them.
  return xml ? "keep" : "unwrap";
}

/** Copy `from`'s children into `to` (in `out`), keeping only what the allow-lists allow. */
function copyChildren(from: Node, to: Node, out: XMLDocument, xml: boolean) {
  for (const child of Array.from(from.childNodes)) {
    if (child.nodeType === Node.TEXT_NODE || child.nodeType === Node.CDATA_SECTION_NODE) {
      const text = (child as CharacterData).data.replace(XML_INVALID, "");
      const parent = to as Element;
      const inStyle = parent.localName === "style";
      to.appendChild(out.createTextNode(inStyle ? cssText(text) : text));
    } else if (child.nodeType === Node.ELEMENT_NODE) {
      const el = child as Element;
      const v = verdict(el, xml);
      if (v === "drop") continue;
      if (v === "unwrap") {
        copyChildren(el, to, out, xml);
        continue;
      }
      const ns = el.namespaceURI ?? XHTML;
      const name = ns === XHTML ? el.localName.toLowerCase() : el.localName;
      const qname = el.prefix && ns !== XHTML ? `${el.prefix}:${name}` : name;
      let copy: Element;
      try {
        copy = out.createElementNS(ns, qname);
      } catch {
        copyChildren(el, to, out, xml);
        continue;
      }
      for (const attr of Array.from(el.attributes)) {
        const value = cleanAttr(el, attr);
        if (value === null) continue;
        try {
          copy.setAttributeNS(attr.namespaceURI, attr.name, value);
        } catch {
          // A name XML can't carry: left out.
        }
      }
      copyChildren(el, copy, out, xml);
      to.appendChild(copy);
    } else if (child.nodeType === Node.PROCESSING_INSTRUCTION_NODE && to === out) {
      // Only a stylesheet inside the book (never XSLT, which could build anything).
      const pi = child as ProcessingInstruction;
      const href = /href\s*=\s*["']([^"']*)["']/i.exec(pi.data)?.[1] ?? "";
      if (pi.target === "xml-stylesheet" && /type\s*=\s*["']text\/css["']/i.test(pi.data) && href && !isOutside(href)) {
        to.appendChild(out.createProcessingInstruction("xml-stylesheet", `type="text/css" href="${href.replace(/["<>&]/g, "")}"`));
      }
    }
    // Comments, doctypes and anything else are left out.
  }
}

/** Read `text` as `mt` and build the cleaned document, or `null` if it can't be read. */
function cleanTree(text: string, mt: string): XMLDocument {
  const parseAs: DOMParserSupportedType =
    mt === "text/html" ? "text/html" : mt === "image/svg+xml" ? "image/svg+xml" : mt === "application/xhtml+xml" ? "application/xhtml+xml" : "application/xml";
  let src = new DOMParser().parseFromString(text, parseAs);
  let xml = parseAs !== "text/html";
  if (xml && (src.getElementsByTagName("parsererror").length || !src.documentElement)) {
    // Not well-formed XML: read it as HTML instead of passing it through untouched.
    src = new DOMParser().parseFromString(text, "text/html");
    xml = false;
  }
  const out = document.implementation.createDocument(null, null, null);
  copyChildren(src, out, out, xml);
  if (!out.documentElement) out.appendChild(out.createElementNS(XHTML, "html"));
  return out;
}

/**
 * Clean a book document (HTML, XHTML, SVG or other XML) given as text. Returns the text to render
 * and the type to render it as: always XML, so it is read exactly as it was cleaned.
 */
export function cleanDocument(text: string, type: string): { text: string; type: string } {
  const mt = mediaType(type);
  const out = cleanTree(text, mt);
  const root = out.documentElement;
  const outType = root.namespaceURI === SVG ? "image/svg+xml" : root.namespaceURI === XHTML ? "application/xhtml+xml" : "application/xml";
  return { text: new XMLSerializer().serializeToString(out), type: outType };
}

/** Clean an (X)HTML chapter given as text; returns the text to render. */
export function cleanMarkup(text: string, type: string): string {
  return cleanDocument(text, type).text;
}

function bytesOf(blob: Blob): Promise<ArrayBuffer> {
  if (typeof blob.arrayBuffer === "function") return blob.arrayBuffer();
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as ArrayBuffer);
    reader.onerror = () => reject(reader.error);
    reader.readAsArrayBuffer(blob);
  });
}

/** The text of a resource foliate hands over (a string, a Blob or a promise of either). */
async function textOf(data: unknown, type: string): Promise<string> {
  const d = await data;
  if (typeof d === "string") return d;
  if (d instanceof Blob) {
    const charset = /charset\s*=\s*"?([\w-]+)/i.exec(type)?.[1];
    const bytes = await bytesOf(d);
    try {
      return new TextDecoder(charset || "utf-8").decode(bytes);
    } catch {
      return new TextDecoder("utf-8").decode(bytes);
    }
  }
  if (d instanceof ArrayBuffer || ArrayBuffer.isView(d)) return new TextDecoder("utf-8").decode(d as ArrayBuffer);
  return d == null ? "" : String(d);
}

/**
 * What the renderer gets for one resource of the book (`data` as foliate hands it over, the
 * declared `type`). Documents and stylesheets are cleaned; types a browser could show as a
 * document but that aren't known are turned into plain text. The type is known at once (foliate
 * reads it synchronously); the data follows.
 */
export function transformResource(data: unknown, type: string): { data: Promise<unknown>; type: string } {
  const mt = mediaType(String(type ?? ""));
  switch (kindOf(mt)) {
    case "html":
    case "xhtml":
      return { data: textOf(data, type).then((t) => cleanDocument(t, mt).text), type: "application/xhtml+xml" };
    case "svg":
      return { data: textOf(data, type).then((t) => cleanDocument(t, mt).text), type: "image/svg+xml" };
    case "xml":
      return { data: textOf(data, type).then((t) => cleanDocument(t, mt).text), type: "application/xml" };
    case "css":
      return { data: textOf(data, type).then(cleanCss), type: "text/css" };
    case "safe":
      return { data: Promise.resolve(data), type: mt };
    default:
      return { data: Promise.resolve(data), type: "text/plain" };
  }
}

/**
 * The `sandbox` of the frames book pages are shown in (foliate creates them; see vite.config.ts).
 * Scripts are not allowed where the engine lets the app listen to a sandboxed page without them
 * (Chromium: WebView2 on Windows). WebKit (macOS, Linux) only delivers events to a frame that may
 * run scripts (https://bugs.webkit.org/show_bug.cgi?id=218086), so there the CSP and the cleaning
 * above are what keep book scripts out.
 */
export function frameSandbox(userAgent: string): string {
  const chromium = /\b(Chrome|Chromium|Edg|HeadlessChrome)\//.test(userAgent);
  return chromium ? "allow-same-origin" : "allow-same-origin allow-scripts";
}
