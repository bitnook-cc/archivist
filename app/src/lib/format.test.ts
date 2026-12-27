import { describe, expect, it } from "vitest";
import type { ItemSummary } from "../api";
import { detailRows, formatBadge, formatNote, isVideo, itemSubtitle, readingText, showPath } from "./format";

describe("file type badge", () => {
  it("shows the type, or several joined", () => {
    expect(formatBadge([{ format: "PDF", namedAs: null }])).toEqual({ label: "PDF", title: null });
    expect(
      formatBadge([
        { format: "CBZ", namedAs: null },
        { format: "PDF", namedAs: null },
      ]),
    ).toEqual({ label: "CBZ · PDF", title: null });
  });

  it("keeps it short: at most two types, then a count", () => {
    const three = [
      { format: "CBZ", namedAs: null },
      { format: "PDF", namedAs: null },
      { format: "EPUB", namedAs: null },
    ];
    expect(formatBadge(three)?.label).toBe("CBZ · PDF +1");
    expect(formatBadge(three, 3)?.label).toBe("CBZ · PDF · EPUB");
  });

  it("says when a file is misnamed", () => {
    expect(formatBadge([{ format: "CBZ", namedAs: "cbr" }])).toEqual({ label: "CBZ", title: "Named .cbr, actually a ZIP comic" });
    expect(formatNote({ format: "ZIP", namedAs: "pdf" })).toBe("Named .pdf, actually a ZIP archive");
    expect(formatNote({ format: "MOBI", namedAs: "epub" })).toBe("Named .epub, actually a MOBI file");
    expect(formatNote({ format: "CBR", namedAs: null })).toBeNull();
  });

  it("has nothing to show without a known type", () => {
    expect(formatBadge([])).toBeNull();
    expect(formatBadge(undefined)).toBeNull();
  });
});

describe("movies and episodes", () => {
  const mkv = [{ format: "MKV", namedAs: null }];
  const item = (over: Partial<ItemSummary>) => ({ title: "Heat", path: [], fields: {}, formats: mkv, reading: "unmarked", progress: null, ...over }) as unknown as ItemSummary;

  it("are watched, not read", () => {
    expect(isVideo(item({}))).toBe(true);
    // A rulebook with a bonus video is still a book.
    expect(isVideo(item({ formats: [{ format: "PDF", namedAs: null }, ...mkv] }))).toBe(false);
    expect(readingText(item({ reading: "read" }))).toBe("Watched");
    expect(readingText(item({ reading: "unmarked" }))).toBeNull();
  });

  it("say the title and year once", () => {
    const movie = item({ path: [{ id: 1, type: "movie", name: "Heat (1995)" }] as ItemSummary["path"], fields: { year: "1995" } });
    expect(itemSubtitle(movie)).toBe("1995");
  });

  it("show the running time and leave out what the title says", () => {
    expect(detailRows({ runtime: "170", code: "S01E02", episode_title: "The Detail" }, [])).toEqual([{ key: "runtime", label: "Running time", value: "2 h 50 min" }]);
  });
});

describe("showPath", () => {
  it("drops only the colon of an additional folder's name", () => {
    expect(showPath("Movies 2:/Heat (1995)/Heat.mkv")).toBe("Movies 2/Heat (1995)/Heat.mkv");
    expect(showPath("Movies 2:")).toBe("Movies 2");
    expect(showPath("Heat: Director/a.mkv")).toBe("Heat: Director/a.mkv");
  });
});
