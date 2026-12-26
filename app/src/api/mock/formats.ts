// File types for the mock, the rules of `archivist_core::format` (design §9, "File types").
import type { FileEntry, FileFormat } from "../types";

const BY_MEDIA: Record<string, string> = {
  "application/pdf": "PDF",
  "application/vnd.comicbook+zip": "CBZ",
  "application/vnd.comicbook-rar": "CBR",
  "application/x-cb7": "CB7",
  "application/epub+zip": "EPUB",
  "application/zip": "ZIP",
  "application/vnd.rar": "RAR",
  "application/x-7z-compressed": "7Z",
  "image/jpeg": "JPG",
  "image/png": "PNG",
  "image/gif": "GIF",
  "image/webp": "WEBP",
  "video/x-matroska": "MKV",
  "video/mp4": "MP4",
};
const KNOWN_EXT = new Set(["pdf", "cbz", "cbr", "cb7", "epub", "zip", "rar", "7z", "jpg", "jpeg", "png", "gif", "webp"]);

function extLabel(ext: string): string | null {
  if (ext === "jpg" || ext === "jpeg") return "JPG";
  return /^[a-z0-9]{1,5}$/.test(ext) ? ext.toUpperCase() : null;
}

/** The type of a file with `mediaType` ("" when unknown) at `path`. */
export function fileFormat(mediaType: string, path: string): FileFormat | null {
  const name = path.split("/").pop() ?? path;
  const dot = name.lastIndexOf(".");
  const ext = dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
  const real = BY_MEDIA[mediaType];
  if (real) {
    const named = ext && KNOWN_EXT.has(ext) ? extLabel(ext) : null;
    return { format: real, namedAs: named && named !== real ? ext : null };
  }
  const format = ext ? extLabel(ext) : null;
  return format ? { format, namedAs: null } : null;
}

/** A file with its type filled in from its media type and path. */
export function withFormat(f: FileEntry): FileEntry {
  const ff = fileFormat(f.mediaType, f.path);
  return { ...f, format: ff?.format ?? null, namedAs: ff?.namedAs ?? null };
}

/** An item's types: preferred file first, main and alternative-format files, each type once. */
export function itemFormats(files: FileEntry[]): FileFormat[] {
  const own = files.filter((f) => f.role === "main" || f.role === "alt-format");
  const ranked = [...(own.length ? own : files)].sort((a, b) => Number(b.preferred) - Number(a.preferred) || Number(b.role === "main") - Number(a.role === "main"));
  const out: FileFormat[] = [];
  for (const f of ranked) {
    const ff = fileFormat(f.mediaType, f.path);
    if (ff && !out.some((o) => o.format === ff.format)) out.push(ff);
  }
  return out;
}
