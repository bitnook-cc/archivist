/** One file inside an EPUB (`<token>/entries`). */
export interface EpubEntry {
  name: string;
  /** Uncompressed size, as the archive states it. */
  size: number;
}

/**
 * How the EPUB renderer (foliate) reads a book's files: one at a time, when it needs them, so
 * the book is never loaded whole. A name the book doesn't have gives null, like foliate's own
 * ZIP loader.
 */
export interface EpubLoader {
  loadText(name: string): Promise<string> | null;
  loadBlob(name: string, type?: string): Promise<Blob> | null;
  getSize(name: string): number;
}

/** A loader over the book's file list and a way to fetch one file (a successful response). */
export function epubLoader(entries: EpubEntry[], read: (name: string) => Promise<Response>): EpubLoader {
  const sizes = new Map(entries.map((e) => [e.name, e.size]));
  return {
    loadText: (name) => (sizes.has(name) ? read(name).then((r) => r.text()) : null),
    loadBlob: (name, type) => (sizes.has(name) ? read(name).then(async (r) => new Blob([await r.arrayBuffer()], type ? { type } : undefined)) : null),
    getSize: (name) => sizes.get(name) ?? 0,
  };
}
