import { describe, expect, it, vi } from "vitest";
import { epubLoader } from "./epub";

describe("epubLoader", () => {
  it("reads only the files asked for, one at a time", async () => {
    const read = vi.fn(async (name: string) => new Response(`<p>${name}</p>`));
    const loader = epubLoader(
      [
        { name: "OEBPS/ch1.xhtml", size: 20 },
        { name: "OEBPS/cover.jpg", size: 9000 },
      ],
      read,
    );
    expect(read).not.toHaveBeenCalled();
    expect(await loader.loadText("OEBPS/ch1.xhtml")).toBe("<p>OEBPS/ch1.xhtml</p>");
    expect(read).toHaveBeenCalledTimes(1);
    const blob = await loader.loadBlob("OEBPS/cover.jpg", "image/jpeg");
    expect(blob?.type).toBe("image/jpeg");
    expect(loader.getSize("OEBPS/cover.jpg")).toBe(9000);
  });

  it("gives null for a file the book doesn't have, without asking for it", () => {
    const read = vi.fn(async () => new Response(""));
    const loader = epubLoader([{ name: "mimetype", size: 20 }], read);
    expect(loader.loadText("OEBPS/none.xhtml")).toBeNull();
    expect(loader.loadBlob("OEBPS/none.css")).toBeNull();
    expect(loader.getSize("OEBPS/none.css")).toBe(0);
    expect(read).not.toHaveBeenCalled();
  });
});

describe("foliate over the loader", () => {
  it("opens a book from its files alone", async () => {
    const { demoEpubFiles } = await import("./mock/reader");
    const { EPUB } = await import("foliate-js/epub.js");
    const files = new Map(demoEpubFiles("A Quiet Library"));
    const asked: string[] = [];
    const loader = epubLoader(
      [...files].map(([name, text]) => ({ name, size: text.length })),
      async (name) => {
        asked.push(name);
        return new Response(files.get(name));
      },
    );
    const book = await new EPUB(loader).init();
    expect(book.sections).toHaveLength(3);
    expect(book.toc?.map((t) => t.label.trim())).toEqual(["The First Box", "Rain on the Skylight", "A Thing Put Right"]);
    // Only the package files so far: chapters wait until they are shown.
    expect(asked).not.toContain("OEBPS/c2.xhtml");
  });
});
