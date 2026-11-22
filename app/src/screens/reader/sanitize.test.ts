import { describe, expect, it } from "vitest";
import { cleanCss, cleanDocument, cleanMarkup, frameSandbox, isOutside, kindOf, mediaType, transformResource } from "./sanitize";

const EVIL = /script|onload|onclick|onerror|iframe|object|evil|tracker|javascript/i;

const CHAPTER = `<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head>
  <link rel="stylesheet" href="style.css"/><link rel="stylesheet" href="https://evil.example/x.css"/>
  <script>alert(1)</script></head>
  <body onload="steal()"><p onclick="x()">Hello</p>
  <img src="images/a.png"/><img src="https://tracker.example/p.gif"/>
  <a href="c2.xhtml">next</a><a href="javascript:alert(1)">bad</a>
  <iframe src="https://evil.example"></iframe><object data="x.swf"></object></body></html>`;

/** Parse what the renderer would get, the way it would (as XML), and return the document. */
function rendered(text: string, type: string): Document {
  const doc = new DOMParser().parseFromString(text, type as DOMParserSupportedType);
  expect(doc.getElementsByTagName("parsererror")).toHaveLength(0);
  return doc;
}

describe("book documents", () => {
  it("lose scripts, handlers and anything that reaches outside", () => {
    const out = cleanMarkup(CHAPTER, "application/xhtml+xml");
    expect(out).not.toMatch(EVIL);
    expect(out).toContain("Hello");
    expect(out).toContain('src="images/a.png"');
    expect(out).toContain('href="c2.xhtml"');
    expect(out).toContain('href="style.css"');
  });

  it("reads broken XHTML as HTML rather than passing it through", () => {
    const out = cleanMarkup("<html><body><p>Hi<script>x()</script><br></body></html>", "application/xhtml+xml");
    expect(out).toContain("Hi");
    expect(out).not.toContain("script");
  });

  it("always come out as well-formed XML, even from HTML", () => {
    const { text, type } = cleanDocument("<p>One<br>two &nbsp; <b>three</p><o:p>word</o:p>", "text/html");
    expect(type).toBe("application/xhtml+xml");
    const doc = rendered(text, type);
    expect(doc.documentElement.namespaceURI).toBe("http://www.w3.org/1999/xhtml");
    expect(doc.body?.textContent).toContain("word"); // an unknown element keeps its text
  });

  // F10, reproduced by reading foliate: these types were rendered with no cleaning at all.
  it.each([
    ["application/xhtml+xml;charset=utf-8"],
    ["TEXT/HTML"],
    ["application/xml"],
    ["text/xml"],
    ["image/svg+xml"],
    ["Application/XHTML+XML ; foo=bar"],
  ])("are cleaned whatever their declared type (%s), from a Blob too", async (type) => {
    const svg = type.toLowerCase().includes("svg");
    const text = svg
      ? `<svg xmlns="http://www.w3.org/2000/svg" onload="evil()"><script>alert(1)</script><a href="javascript:alert(1)"><text>Hi</text></a></svg>`
      : CHAPTER;
    for (const data of [text, new Blob([text], { type }), Promise.resolve(new Blob([text]))]) {
      const out = transformResource(data, type);
      const body = String(await out.data);
      expect(body).not.toMatch(EVIL);
      expect(body).toContain(svg ? "Hi" : "Hello");
      expect(out.type).not.toContain(";");
    }
  });

  it("keep SVG drawings but not their scripts or link-setting animations", () => {
    const { text, type } = cleanDocument(
      `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">
        <rect width="10" height="10" style="fill: url(https://evil.example/x)"/>
        <a xlink:href="#x"><animate attributeName="href" to="javascript:alert(1)"/><set attributeName="onclick" to="alert(1)"/>
        <use xlink:href="data:image/svg+xml,&lt;svg onload=alert(1)&gt;"/><circle r="2"/></a>
        <foreignObject><div xmlns="http://www.w3.org/1999/xhtml"><script>x()</script>ok</div></foreignObject></svg>`,
      "image/svg+xml",
    );
    expect(type).toBe("image/svg+xml");
    expect(text).not.toMatch(/evil|javascript|animate|onclick|script|data:image\/svg/);
    expect(text).toContain("<rect");
    expect(text).toContain("<circle");
    expect(text).toContain("ok");
  });

  // The classic mutation: a sanitiser that parses with scripting off sees a harmless attribute; a
  // page that re-parses the same text as HTML with scripting on sees an <img onerror>.
  it("can't be tricked by <noscript> or raw-text elements", () => {
    for (const html of [
      `<noscript><p title="</noscript><img src=x onerror=alert(1)>"></p></noscript>`,
      `<style><img src=x onerror=alert(1)></style><p>ok</p>`,
      `<svg><style><img src=x onerror=alert(1)></style></svg>`,
      `<math><mtext><table><mglyph><style><img src=x onerror=alert(1)>`,
      `<xmp><img src=x onerror=alert(1)></xmp>`,
      `<template><img src=x onerror=alert(1)></template>`,
    ]) {
      const { text, type } = cleanDocument(html, "text/html");
      const doc = rendered(text, type);
      for (const el of Array.from(doc.getElementsByTagName("*"))) {
        expect(el.localName).not.toMatch(/^(noscript|template|xmp|mglyph)$/);
        for (const attr of Array.from(el.attributes)) expect(attr.name).not.toMatch(/^on/i);
      }
    }
  });

  it("pass inline styles and <style> through the stylesheet cleaner", () => {
    const out = cleanMarkup(
      `<html xmlns="http://www.w3.org/1999/xhtml"><head><style>body { background: url(https://evil.example/a.png) } @import "https://evil.example/b.css";</style></head>
      <body><p style="background-image: url('https://evil.example/c.png'); color: red">x</p></body></html>`,
      "application/xhtml+xml",
    );
    expect(out).not.toContain("evil");
    expect(out).toContain("color: red");
  });

  it("drop links that would leave the book or the frame", () => {
    const out = cleanMarkup(
      `<html xmlns="http://www.w3.org/1999/xhtml"><head><base href="https://evil.example/"/><meta http-equiv="refresh" content="0;url=javascript:x"/></head>
      <body xml:base="https://evil.example/"><a href="h&#9;ttps://evil.example">tab</a><a href=" &#10;javascript:alert(1)">nl</a>
      <a href="c2.xhtml" target="_top">top</a><form action="x"><input/></form></body></html>`,
      "application/xhtml+xml",
    );
    expect(out).not.toMatch(/evil|javascript|_top|target|refresh|form|input/);
    expect(out).toContain('href="c2.xhtml"');
  });

  it("keep only stylesheet processing instructions from inside the book", () => {
    const out = cleanMarkup(
      `<?xml-stylesheet type="text/xsl" href="evil.xsl"?><?xml-stylesheet type="text/css" href="blob:x/1"?><?xml-stylesheet type="text/css" href="https://evil.example/a.css"?><html xmlns="http://www.w3.org/1999/xhtml"><body/></html>`,
      "application/xhtml+xml",
    );
    expect(out).not.toContain("evil");
    expect(out).toContain('href="blob:x/1"');
  });

  it("know what is outside the book", () => {
    expect(isOutside("https://x.example/a.png")).toBe(true);
    expect(isOutside("//x.example/a.png")).toBe(true);
    expect(isOutside("javascript:alert(1)")).toBe(true);
    expect(isOutside("file:///etc/passwd")).toBe(true);
    expect(isOutside("h\tttps://x.example")).toBe(true);
    expect(isOutside("\u0001 java\nscript:alert(1)")).toBe(true);
    expect(isOutside("/\\x.example/a.png")).toBe(true);
    expect(isOutside("data:image/svg+xml,<svg/>")).toBe(true);
    expect(isOutside("data:text/html,<script>")).toBe(true);
    expect(isOutside("images/a.png")).toBe(false);
    expect(isOutside("../a.css")).toBe(false);
    expect(isOutside("blob:http://localhost/123")).toBe(false);
    expect(isOutside("data:image/png;base64,AAAA")).toBe(false);
    expect(isOutside("#note1")).toBe(false);
  });

  it("strip remote parts of stylesheets", () => {
    const css = `@import url("https://fonts.example/f.css"); @import "local.css";
      body { background: url(https://x.example/bg.png) } h1 { background: url(img/h.png) }
      h2 { background: url(\\68 ttps://x.example/esc.png) } h3 { background-image: image-set("https://x.example/s.png" 1x) }`;
    const out = cleanCss(css);
    expect(out).not.toContain("example");
    expect(out).toContain('@import "local.css"');
    expect(out).toContain("url(img/h.png)");
  });

  it("name types the way the renderer sees them", () => {
    expect(mediaType(" TEXT/HTML; charset=UTF-8")).toBe("text/html");
    expect(kindOf("application/x-dtbook+xml")).toBe("xml");
    expect(kindOf("image/png")).toBe("safe");
    expect(kindOf("application/x-something")).toBe("other");
  });

  it("hand over unknown types as plain text and images untouched", async () => {
    const blob = new Blob(["<script>x</script>"]);
    const unknown = transformResource(blob, "application/x-weird");
    expect(unknown.type).toBe("text/plain");
    const img = transformResource(blob, "image/PNG");
    expect(img.type).toBe("image/png");
    expect(await img.data).toBe(blob);
  });
});

describe("book page frames", () => {
  it("can't run scripts in Chromium (WebView2); WebKit needs them for events", () => {
    expect(frameSandbox("Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36 Edg/130.0")).toBe("allow-same-origin");
    expect(frameSandbox("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)")).toBe("allow-same-origin allow-scripts");
  });
});
