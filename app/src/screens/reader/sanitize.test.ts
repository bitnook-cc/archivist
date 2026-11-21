import { describe, expect, it } from "vitest";
import { cleanCss, cleanMarkup, isOutside } from "./sanitize";

describe("book documents", () => {
  it("lose scripts, handlers and anything that reaches outside", () => {
    const text = `<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head>
      <link rel="stylesheet" href="style.css"/><link rel="stylesheet" href="https://evil.example/x.css"/>
      <script>alert(1)</script></head>
      <body onload="steal()"><p onclick="x()">Hello</p>
      <img src="images/a.png"/><img src="https://tracker.example/p.gif"/>
      <a href="c2.xhtml">next</a><a href="javascript:alert(1)">bad</a>
      <iframe src="https://evil.example"></iframe><object data="x.swf"></object></body></html>`;
    const out = cleanMarkup(text, "application/xhtml+xml");
    expect(out).not.toMatch(/script|onload|onclick|iframe|object|evil|tracker|javascript/i);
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

  it("know what is outside the book", () => {
    expect(isOutside("https://x.example/a.png")).toBe(true);
    expect(isOutside("//x.example/a.png")).toBe(true);
    expect(isOutside("javascript:alert(1)")).toBe(true);
    expect(isOutside("file:///etc/passwd")).toBe(true);
    expect(isOutside("images/a.png")).toBe(false);
    expect(isOutside("../a.css")).toBe(false);
    expect(isOutside("blob:http://localhost/123")).toBe(false);
    expect(isOutside("data:image/png;base64,AAAA")).toBe(false);
    expect(isOutside("#note1")).toBe(false);
  });

  it("strip remote parts of stylesheets", () => {
    const css = `@import url("https://fonts.example/f.css"); @import "local.css";
      body { background: url(https://x.example/bg.png) } h1 { background: url(img/h.png) }`;
    const out = cleanCss(css);
    expect(out).not.toContain("example");
    expect(out).toContain('@import "local.css"');
    expect(out).toContain("url(img/h.png)");
  });
});
