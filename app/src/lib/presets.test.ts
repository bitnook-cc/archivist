import { describe, expect, it } from "vitest";
import { renderTemplate, syncTemplate } from "./presets";

describe("syncTemplate", () => {
  it("rewrites the folder part when the order changes", () => {
    expect(syncTemplate("{publisher}/{series}/{series} v{volume:02}.{ext}", ["publisher", "series"], ["series", "publisher"])).toBe(
      "{series}/{publisher}/{series} v{volume:02}.{ext}",
    );
  });
  it("adds and removes folders", () => {
    expect(syncTemplate("{publisher}/{series}/{file}", ["publisher", "series"], ["publisher", "series", "genre"])).toBe("{publisher}/{series}/{genre}/{file}");
    expect(syncTemplate("{publisher}/{series}/{file}", ["publisher", "series"], ["series"])).toBe("{series}/{file}");
  });
  it("writes tag-group folders as optional", () => {
    const t = "{publisher}/{series}/{series} v{volume:02}.{ext}";
    const added = syncTemplate(t, ["publisher", "series"], ["universe", "publisher", "series"], ["universe"]);
    expect(added).toBe("{universe?}/{publisher}/{series}/{series} v{volume:02}.{ext}");
    // Moving and removing it again keeps the pattern in step.
    expect(syncTemplate(added, ["universe", "publisher", "series"], ["publisher", "universe", "series"], ["universe"])).toBe(
      "{publisher}/{universe?}/{series}/{series} v{volume:02}.{ext}",
    );
    expect(syncTemplate(added, ["universe", "publisher", "series"], ["publisher", "series"], ["universe"])).toBe(t);
  });
  it("leaves a hand-made pattern alone", () => {
    expect(syncTemplate("Comics/{series}/{file}", ["publisher", "series"], ["series", "publisher"])).toBe("Comics/{series}/{file}");
  });
});

describe("renderTemplate", () => {
  it("fills in sample values and pads numbers", () => {
    expect(renderTemplate("{publisher}/{series} v{volume:02}.{ext}", { publisher: "Image", series: "Saga", volume: "1", ext: "cbz" }).path).toBe("Image / Saga v01.cbz");
  });
  it("writes a prefixed optional part only when it has a value", () => {
    const t = "{series} v{volume:02}{ - subtitle?}.{ext}";
    expect(renderTemplate(t, { series: "Saga", volume: "1", ext: "cbz" }).path).toBe("Saga v01.cbz");
    expect(renderTemplate(t, { series: "Saga", volume: "1", subtitle: "Book One", ext: "cbz" }).path).toBe("Saga v01 - Book One.cbz");
    expect(renderTemplate("{a:02?}", { a: "3" }).path).toBe("03");
  });
});
