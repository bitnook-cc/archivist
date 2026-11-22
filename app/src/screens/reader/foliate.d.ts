// The parts of foliate-js (MIT, https://github.com/johnfactotum/foliate-js) the EPUB reader uses.
declare module "foliate-js/view.js" {
  export interface TocItem {
    label: string;
    href: string;
    subitems?: TocItem[];
  }

  export interface FoliateBook {
    toc?: TocItem[];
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
