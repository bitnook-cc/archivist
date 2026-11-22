import { describe, expect, it } from "vitest";
import { buildComics, buildTtrpg } from "./data";

describe("mock libraries", () => {
  it("hold a folder of images as one item: its cover the main image, the rest pages", () => {
    for (const lib of [buildTtrpg(false), buildComics(200, false)]) {
      const folder = lib.items.find((i) => i.title === "Moebius Sketchbook");
      expect(folder).toBeTruthy();
      const main = folder!.files.filter((f) => f.role === "main");
      expect(main.map((f) => f.path)).toEqual(["Downloads/Moebius Sketchbook/cover.jpg"]);
      expect(main[0].preferred).toBe(true);
      expect(folder!.files.filter((f) => f.role === "page")).toHaveLength(47);
    }
  });
});
