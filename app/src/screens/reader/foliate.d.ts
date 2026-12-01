// The parts of foliate-js (MIT, https://github.com/johnfactotum/foliate-js) the EPUB reader uses.
declare module "foliate-js/view.js" {
  export interface TocItem {
    label: string;
    href: string;
    subitems?: TocItem[];
  }

  export interface FoliateBook {
    toc?: TocItem[];
    /** The spine, in order. `createDocument` parses one (no scripts run, nothing is loaded). */
    sections?: { createDocument?(): Promise<Document>; linear?: string }[];
    metadata?: { title?: unknown; language?: unknown };
    /** Fires `data` with `{ data, type, name }` for every resource before it is handed to the renderer. */
    transformTarget?: EventTarget;
    /** Revokes the blob URLs of its resources. */
    destroy?(): void;
  }

  export interface RelocateDetail {
    fraction: number;
    cfi: string;
    tocItem?: { label?: string; href?: string } | null;
    section?: { current: number; total: number };
  }

  export interface Paginator extends HTMLElement {
    setStyles(styles: string | [string, string]): void;
    readonly atEnd?: boolean;
    next(): Promise<void>;
    prev(): Promise<void>;
    /** Show section `index` at `anchor` (a range or element of its document, or a function of the document giving one). */
    goTo(target: { index: number; anchor?: Range | Element | number | ((doc: Document) => Range | Element | number | null) }): Promise<void>;
    /** The section(s) on screen: their documents and the overlay that draws on them. */
    getContents(): { index: number; doc: Document; overlayer?: import("foliate-js/overlayer.js").Overlayer }[];
  }

  export interface FoliateView extends HTMLElement {
    book: FoliateBook;
    renderer: Paginator;
    open(book: FoliateBook | Blob | string): Promise<void>;
    init(opts: { lastLocation?: string | null; showTextStart?: boolean }): Promise<void>;
    close(): void;
    goTo(target: string | number): Promise<unknown>;
    goToFraction(fraction: number): Promise<void>;
    goLeft(): Promise<void>;
    goRight(): Promise<void>;
    next(): Promise<void>;
    prev(): Promise<void>;
  }

  export function makeBook(file: Blob | string): Promise<FoliateBook>;
}

declare module "foliate-js/epub.js" {
  import type { FoliateBook } from "foliate-js/view.js";
  /** An EPUB read through `loader`, one file at a time (`EpubLoader` in api/epub.ts). */
  export class EPUB {
    constructor(loader: {
      loadText(name: string): Promise<string> | null;
      loadBlob(name: string, type?: string): Promise<Blob> | null;
      getSize(name: string): number;
    });
    init(): Promise<FoliateBook>;
  }
}

declare module "foliate-js/overlayer.js" {
  type Draw = (rects: DOMRect[], options?: Record<string, unknown>) => Element;
  export class Overlayer {
    add(key: string, range: Range, draw: Draw, options?: Record<string, unknown>): void;
    remove(key: string): void;
    redraw(): void;
    static highlight: Draw;
    static outline: Draw;
  }
}

declare module "foliate-js/text-walker.js" {
  export const textWalker: unknown;
}

declare module "foliate-js/search.js" {
  export function searchMatcher(
    textWalker: unknown,
    opts: { defaultLocale?: string; matchCase?: boolean; matchDiacritics?: boolean; matchWholeWords?: boolean },
  ): (doc: Document, query: string) => Iterable<{ range: Range; excerpt: unknown }>;
}
