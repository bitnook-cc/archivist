import { ChevronRight, Cloud, Copy, ExternalLink, FolderSearch, Images, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { api, type FileEntry, type Item } from "../../api";
import { basename, formatBytes, formatNote, plural, showPath } from "../../lib/format";
import { IconButton, toast, Truncate } from "../../ui";

const ROLE_LABEL: Record<string, string> = { "alt-format": "Other format", supplement: "Extra", extra: "Extra", page: "Image" };

/**
 * The item's files. A folder of images (its images other than the main one have the role
 * `page`) says how many images it holds and lists its main image; the others stay folded
 * away until asked for, so a folder of hundreds of pages doesn't fill Details.
 */
export function ItemFiles({ item }: { item: Pick<Item, "files"> }) {
  const [open, setOpen] = useState(false);
  const pages = item.files.filter((f) => f.role === "page");
  const shown = item.files.filter((f) => f.role !== "page");
  const heading = pages.length > 0 ? plural(item.files.length, "image") : item.files.length === 1 ? "File" : `Files (${item.files.length})`;
  const others = plural(pages.length, shown.length > 0 ? "other image" : "image");
  return (
    <>
      <h3>{heading}</h3>
      <ul className="files" role="list">
        {shown.map((f) => (
          <FileRow key={f.hash + f.path} file={f} />
        ))}
      </ul>
      {pages.length > 0 && (
        <>
          <button type="button" className="disclosure" aria-expanded={open} onClick={() => setOpen(!open)}>
            <ChevronRight size={14} className="disclosure__chev" />
            <Images size={14} />
            <span>{open ? `Hide the ${others}` : `Show the ${others}`}</span>
          </button>
          {open && (
            <ul className="files" role="list" aria-label="Images">
              {pages.map((f) => (
                <FileRow key={f.hash + f.path} file={f} />
              ))}
            </ul>
          )}
        </>
      )}
    </>
  );
}

function FileRow({ file }: { file: FileEntry }) {
  const missing = file.state === "missing";
  // Online-only: opening it makes the cloud app download it; showing it in the folder doesn't.
  const cloud = file.state === "pending";
  const run = (fn: (p: string) => Promise<void>) => fn(file.path).catch((e) => toast({ tone: "error", title: "Couldn't do that", description: String(e) }));
  const note = file.format ? formatNote({ format: file.format, namedAs: file.namedAs }) : null;
  return (
    <li className={["file", missing && "is-missing"].filter(Boolean).join(" ")}>
      <div className="file__main">
        <div className="file__name">
          <Truncate>{basename(file.path)}</Truncate>
          {file.role !== "main" && file.role !== "page" && <span className="file__role">{ROLE_LABEL[file.role]}</span>}
        </div>
        <div className="file__meta">
          {missing ? (
            <span className="file__warn"><TriangleAlert size={12} /> Can’t find this file</span>
          ) : (
            <>
              {cloud && (
                <>
                  <span className="file__cloud">
                    <Cloud size={12} aria-hidden /> Online only
                  </span>
                  <span aria-hidden>·</span>
                </>
              )}
              {file.format && (
                <>
                  <span className="file__format" title={note ?? undefined}>
                    {file.format}
                    {file.namedAs && <span className="file__named"> (named .{file.namedAs})</span>}
                  </span>
                  <span aria-hidden>·</span>
                </>
              )}
              <span>{formatBytes(file.size)}</span>
            </>
          )}
        </div>
        {/* Where it is, from the library folder: in full, wrapping, and selectable. */}
        <div className="file__path">
          <span className="file__path-text" title="Path in the library folder">
            {showPath(file.path)}
          </span>
          <IconButton label="Copy path" icon={<Copy size={13} />} size="sm" onClick={() => copyPath(file.path)} />
        </div>
      </div>
      <div className="file__actions">
        <IconButton label={cloud ? "Open (downloads it)" : "Open"} icon={<ExternalLink size={15} />} size="sm" disabled={missing} onClick={() => run(api.openPath)} />
        <IconButton label="Show in folder" icon={<FolderSearch size={15} />} size="sm" disabled={missing} onClick={() => run(api.revealPath)} />
      </div>
    </li>
  );
}

function copyPath(path: string) {
  navigator.clipboard
    ?.writeText(path)
    .then(() => toast({ tone: "success", title: "Copied the path" }))
    .catch((e) => toast({ tone: "error", title: "Couldn’t copy the path", description: String(e) }));
}
