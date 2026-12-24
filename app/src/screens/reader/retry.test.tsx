// A page that can't be loaded: asked for once more by itself, then the reason and "Try again".
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { setBackend, type Backend, type ReaderBook } from "../../api";
import { TooltipProvider } from "../../ui";
import { PagedReader } from "./PagedReader";

const book: ReaderBook = {
  token: "0123456789abcdef0123456789abcdef",
  uid: "itm_1",
  kind: "comic",
  title: "Vox Machina Origins",
  pages: 3,
  sizes: [],
  position: "0",
  reading: "reading",
  rtl: false,
  path: "Vox Machina Origins v01.cbz",
  lookup: false,
};

// jsdom lays nothing out: give the stage a size.
const sizes = { clientWidth: 1000, clientHeight: 800 };
const fetchMock = vi.fn<(url: string) => Promise<Response>>();
beforeAll(() => {
  for (const [k, v] of Object.entries(sizes)) Object.defineProperty(HTMLElement.prototype, k, { configurable: true, get: () => v });
  Object.defineProperty(Element.prototype, "scrollTo", { configurable: true, value: () => undefined });
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => undefined, removeItem: () => undefined, clear: () => undefined });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
  vi.stubGlobal("fetch", fetchMock);
});
afterAll(() => {
  for (const k of Object.keys(sizes)) delete (HTMLElement.prototype as unknown as Record<string, unknown>)[k];
  vi.unstubAllGlobals();
});
afterEach(() => {
  cleanup();
  fetchMock.mockReset();
});

function open() {
  setBackend({
    readerPageUrl: (_b: ReaderBook, p: number, _w?: number, retry?: number) => `http://page/${p}${retry ? `?retry=${retry}` : ""}`,
  } as unknown as Backend);
  render(
    <TooltipProvider>
      <PagedReader book={book} onProgress={() => undefined} onClose={() => undefined} onOpenElsewhere={() => undefined} />
    </TooltipProvider>,
  );
}
const image = (n = 1) => screen.getByAltText(`Page ${n} of 3`) as HTMLImageElement;
const failure = () => screen.queryByText("This page couldn’t be shown.");
const answer = async (status: number, body = "") => new Response(body, { status });

describe("a page that can't be loaded", () => {
  it("is asked for once more by itself, and shown when it arrives", async () => {
    fetchMock.mockImplementation(() => answer(200));
    open();
    fireEvent.error(image());
    await waitFor(() => expect(image().src).toBe("http://page/0?retry=1"));
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(failure()).toBeNull();
  });

  it("says why after the second failure, and Try again brings it back", async () => {
    fetchMock.mockImplementationOnce(() => answer(500, "The program stopped."));
    open();
    fireEvent.error(image());
    await waitFor(() => expect(screen.getByText("The program stopped.")).toBeTruthy());
    expect(failure()).toBeTruthy();
    fetchMock.mockImplementationOnce(() => answer(200));
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(image().src).toBe("http://page/0?retry=2"));
    expect(failure()).toBeNull();
  });

  it("does not go round in circles when what arrives is no picture", async () => {
    fetchMock.mockImplementation(() => answer(200));
    open();
    fireEvent.error(image());
    await waitFor(() => expect(image().src).toContain("retry=1"));
    fireEvent.error(image());
    expect(failure()).toBeTruthy();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("is tried afresh when the reader turns back to it", async () => {
    fetchMock.mockImplementation(() => Promise.reject(new Error("gone")));
    open();
    fireEvent.error(image());
    await waitFor(() => expect(failure()).toBeTruthy());
    fireEvent.keyDown(window, { key: "ArrowRight" });
    expect(image(2)).toBeTruthy();
    fireEvent.keyDown(window, { key: "ArrowLeft" });
    expect(failure()).toBeNull();
    expect(image()).toBeTruthy();
  });
});
