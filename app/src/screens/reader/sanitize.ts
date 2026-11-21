// Book documents are untrusted. The app's CSP already refuses scripts that aren't the app's own
// (EPUB pages are blob: documents, which inherit it), so this is the second lock: before a chapter
// is handed to the renderer, anything that could run code or reach the network is taken out.
// Styles stay (books look like themselves), and so do links inside the book.

const DROP = "script, iframe, frame, frameset, object, embed, applet, form, base, meta[http-equiv], portal";
/** Attributes that may point somewhere. */
const URL_ATTRS = ["src", "href", "xlink:href", "poster", "data", "action", "formaction", "background", "srcset"];

/** Whether a URL leaves the book (anything with a scheme other than the renderer's own blob:/data:). */
export function isOutside(url: string): boolean {
  const u = url.trim().toLowerCase();
  if (u.startsWith("blob:") || u.startsWith("data:image/") || u.startsWith("#")) return false;
  // A scheme is letters followed by ':' before any '/', '?' or '#'.
  return /^[a-z][a-z0-9+.-]*:/.test(u) || u.startsWith("//");
}

/** Remove what could run or fetch from the outside, in place. */
export function cleanDocument(doc: Document): Document {
  doc.querySelectorAll(DROP).forEach((el) => el.remove());
  for (const el of Array.from(doc.querySelectorAll("*"))) {
    for (const attr of Array.from(el.attributes)) {
      const name = attr.name.toLowerCase();
      if (name.startsWith("on")) el.removeAttribute(attr.name);
      else if (URL_ATTRS.includes(name)) {
        const value = name === "srcset" ? attr.value.split(",").map((s) => s.trim().split(/\s+/)[0]).join(" ") : attr.value;
        const parts = name === "srcset" ? value.split(" ") : [value];
        if (parts.some(isOutside)) el.removeAttribute(attr.name);
      }
    }
    // A link elsewhere stays readable as text, but can't be followed from the book.
    if (el.localName === "a" && el.getAttribute("href") === null) el.removeAttribute("target");
  }
  // Stylesheets that would fetch from the network.
  doc.querySelectorAll("link").forEach((link) => {
    const href = link.getAttribute("href");
    if (href && isOutside(href)) link.remove();
  });
  return doc;
}

/** Clean an (X)HTML chapter given as text; returns the text to render. */
export function cleanMarkup(text: string, type: string): string {
  const mime = type.includes("xhtml") || type.includes("xml") ? "application/xhtml+xml" : "text/html";
  const doc = new DOMParser().parseFromString(text, mime as DOMParserSupportedType);
  if (doc.querySelector("parsererror")) {
    // Not well-formed XHTML: read it as HTML instead of passing it through untouched.
    const html = new DOMParser().parseFromString(text, "text/html");
    cleanDocument(html);
    return "<!DOCTYPE html>" + html.documentElement.outerHTML;
  }
  cleanDocument(doc);
  return new XMLSerializer().serializeToString(doc);
}

/** CSS that fetches from outside the book (`@import url(https://…)`, `url(https://…)`) loses those parts. */
export function cleanCss(css: string): string {
  return css
    .replace(/@import\s+(url\()?\s*["']?([^"')\s;]+)["']?\s*\)?[^;]*;/gi, (m, _u, url: string) => (isOutside(url) ? "" : m))
    .replace(/url\(\s*["']?([^"')]+)["']?\s*\)/gi, (m, url: string) => (isOutside(url) ? "none" : m));
}
