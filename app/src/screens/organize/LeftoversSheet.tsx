import { useVirtualizer } from "@tanstack/react-virtual";
import { File, FileText, Folder, FolderCheck, FolderOpen, Trash2, TriangleAlert } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { api, type LeftoverFile, type LeftoverFolder, type LeftoverPreview, type Leftovers, type LeftoversReport } from "../../api";
import { invalidateLibrary } from "../../api/queries";
import { basename, formatBytes, plural, showPath } from "../../lib/format";
import { isMac, useBusy, useUI } from "../../state/store";
import { Button, Dialog, EmptyState, Loading, ProgressBar, SearchField, Segmented, toast, Truncate } from "../../ui";
import "./organize.css";

const BIN = isMac ? "Trash" : "Recycle Bin";

type Tab = "safe" | "notes" | "kept";

/** Nothing in the folder is unique: ticked from the start. Notes of downloads are for the user to judge. */
export const isSafe = (f: LeftoverFolder) => f.kind !== "clutter" && f.kind !== "other";

/** The same note (by content) in however many folders. */
export interface Note {
  key: string;
  file: LeftoverFile;
  /** Full path of one of them, to show. */
  path: string;
  folders: LeftoverFolder[];
}

const noteKey = (folder: LeftoverFolder, f: LeftoverFile) => f.same ?? `${folder.path}/${f.path}`;
const notesOf = (folder: LeftoverFolder) => folder.files.filter((f) => f.kind === "clutter");

/** The different notes in `folders`, the most common first. */
export function groupNotes(folders: LeftoverFolder[]): Note[] {
  const notes = new Map<string, Note>();
  for (const folder of folders)
    for (const file of notesOf(folder)) {
      const key = noteKey(folder, file);
      const note = notes.get(key);
      if (!note) notes.set(key, { key, file, path: `${folder.path}/${file.path}`, folders: [folder] });
      else if (!note.folders.includes(folder)) note.folders.push(folder);
    }
  return [...notes.values()].sort((a, b) => b.folders.length - a.folders.length || a.path.localeCompare(b.path));
}

const failed = (title: string) => (e: unknown) => toast({ tone: "error", title, description: String(e) });

/** Look through what Organize left behind, and move what isn't needed to the Recycle Bin. */
export function LeftoversSheet() {
  const open = useUI((s) => s.sheet === "leftovers");
  const openSheet = useUI((s) => s.openSheet);
  const lockSheet = useUI((s) => s.lockSheet);
  const busy = useBusy();
  const [found, setFound] = useState<Leftovers | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [tab, setTab] = useState<Tab>("safe");
  const [byNote, setByNote] = useState(true);
  const [filter, setFilter] = useState("");
  /** Ticked folders, and single files of folders that stay. */
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [files, setFiles] = useState<ReadonlySet<string>>(new Set());
  /** Notes the user said can go. */
  const [okNotes, setOkNotes] = useState<ReadonlySet<string>>(new Set());
  const okRef = useRef(okNotes);
  okRef.current = okNotes;
  const [asking, setAsking] = useState(false);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [stopping, setStopping] = useState(false);
  const [skipped, setSkipped] = useState<LeftoversReport["skipped"]>([]);
  /** Folders offered before: looking again keeps what the user ticked and unticked. */
  const offered = useRef<Set<string>>(new Set());
  const working = progress !== null;

  useEffect(() => {
    if (!open) return;
    offered.current = new Set();
    setFound(null);
    setChosen(new Set());
    setFiles(new Set());
    setOkNotes(new Set());
    setSkipped([]);
    setFilter("");
    setAsking(false);
  }, [open]);

  useEffect(() => {
    if (!open || busy || working) return;
    let alive = true;
    setError("");
    api
      .leftoversFind()
      .then((l) => {
        if (!alive) return;
        const was = offered.current;
        // New since: the same rules, with the notes the user already said can go.
        const canGo = (f: LeftoverFolder) => isSafe(f) || notesOf(f).every((n) => okRef.current.has(noteKey(f, n)));
        setChosen((c) => new Set(l.folders.filter((f) => c.has(f.path) || (!was.has(f.path) && canGo(f))).map((f) => f.path)));
        const there = new Set(l.kept.flatMap((k) => k.files.map((f) => `${k.path}/${f.path}`)));
        setFiles((c) => new Set([...c].filter((p) => there.has(p))));
        offered.current = new Set([...was, ...l.folders.map((f) => f.path)]);
        if (!was.size) setTab(l.folders.some(isSafe) ? "safe" : l.folders.length ? "notes" : l.kept.length ? "kept" : "safe");
        setFound(l);
      })
      .catch((e) => alive && setError(String(e)));
    return () => {
      alive = false;
    };
  }, [open, attempt, busy, working]);

  useEffect(() => {
    if (!open) return;
    let un: (() => void) | undefined;
    let dead = false;
    api
      .onLeftoversProgress((p) => setProgress((was) => was && p))
      .then((u) => (dead ? u() : (un = u)))
      .catch(() => undefined);
    return () => {
      dead = true;
      un?.();
    };
  }, [open]);

  useEffect(() => {
    if (!working) return;
    lockSheet(true);
    return () => lockSheet(false);
  }, [working, lockSheet]);

  const groups = useMemo(() => {
    const folders = found?.folders ?? [];
    return { safe: folders.filter(isSafe), notes: folders.filter((f) => !isSafe(f)), kept: found?.kept ?? [] };
  }, [found]);
  const notes = useMemo(() => groupNotes(groups.notes), [groups]);

  const words = filter.trim().toLowerCase();
  const shown = useMemo(() => {
    const has = (f: LeftoverFolder) => !words || showPath(f.path).toLowerCase().includes(words) || f.files.some((x) => x.path.toLowerCase().includes(words));
    return groups[tab].filter(has);
  }, [groups, tab, words]);
  const shownNotes = useMemo(() => notes.filter((n) => !words || n.file.path.toLowerCase().includes(words)), [notes, words]);

  const tick = (paths: string[], on: boolean) =>
    setChosen((c) => {
      const next = new Set(c);
      for (const p of paths) {
        if (on) next.add(p);
        else next.delete(p);
      }
      return next;
    });
  const tickFile = (path: string, on: boolean) =>
    setFiles((c) => {
      const next = new Set(c);
      if (on) next.add(path);
      else next.delete(path);
      return next;
    });
  /** A folder is ticked once every note in it can go. */
  const judge = (judged: Note[], on: boolean) => {
    const ok = new Set(okNotes);
    for (const n of judged) {
      if (on) ok.add(n.key);
      else ok.delete(n.key);
    }
    setOkNotes(ok);
    const touched = [...new Set(judged.flatMap((n) => n.folders))];
    if (on) tick(touched.filter((f) => notesOf(f).every((x) => ok.has(noteKey(f, x)))).map((f) => f.path), true);
    else tick(touched.map((f) => f.path), false);
  };

  async function clean() {
    setAsking(false);
    setStopping(false);
    setSkipped([]);
    setProgress({ done: 0, total: chosen.size + files.size });
    try {
      const r = await api.leftoversClean([...chosen], [...files]);
      const what = [r.folders && plural(r.folders, "folder"), r.files && plural(r.files, "file")].filter(Boolean).join(" and ");
      if (what) toast({ tone: "success", title: `Moved ${what} to the ${BIN}`, description: r.stopped ? "Stopped. The rest is still where it was." : undefined });
      setSkipped(r.skipped);
    } catch (e) {
      failed("That didn’t work")(e);
    } finally {
      setProgress(null);
      setAttempt((a) => a + 1);
      void invalidateLibrary();
    }
  }

  const close = () => openSheet(null);
  const total = chosen.size + files.size;
  const picked = [chosen.size && plural(chosen.size, "folder"), files.size && plural(files.size, "file")].filter(Boolean).join(" and ");
  const count = (list: LeftoverFolder[]) => list.filter((f) => chosen.has(f.path)).length;
  const empty = found && !found.folders.length && !found.kept.length;

  const footer = working ? (
    <>
      <span className="org__foot-note">What has been moved so far stays in the {BIN}.</span>
      <div className="spacer" />
      <Button
        variant="secondary"
        disabled={stopping}
        onClick={() => {
          setStopping(true);
          api.planCancel().catch((e) => {
            setStopping(false);
            failed("Couldn’t stop")(e);
          });
        }}
      >
        {stopping ? "Stopping…" : "Stop"}
      </Button>
    </>
  ) : !found || empty ? (
    <Button variant="primary" onClick={close}>
      Close
    </Button>
  ) : (
    <>
      <span className="org__foot-note">You can restore everything from the {BIN}.</span>
      <div className="spacer" />
      <Button variant="secondary" onClick={close}>
        Close
      </Button>
      <Button variant="primary" size="lg" icon={<Trash2 size={15} />} disabled={!total || busy} onClick={() => setAsking(true)}>
        {total ? `Move ${picked} to the ${BIN}…` : `Move to the ${BIN}`}
      </Button>
    </>
  );

  return (
    <Dialog open={open} onOpenChange={(o) => !o && close()} title="Clean up folders" size="xl" locked={working} className="org-dialog" footer={footer}>
      {working ? (
        <div className="org__progress">
          <ProgressBar value={progress.done} max={progress.total || 1} label="Progress" />
          <p>
            Moving {progress.done.toLocaleString()} of {progress.total.toLocaleString()} to the {BIN}…
          </p>
          {progress.total > 50 && <p className="muted">Many folders can take a few minutes.</p>}
        </div>
      ) : error ? (
        <EmptyState compact icon={<TriangleAlert size={26} />} title="Couldn’t look for folders" action={<Button onClick={() => setAttempt((a) => a + 1)}>Try again</Button>}>
          {error}
        </EmptyState>
      ) : !found || busy ? (
        <Loading label={busy ? "Waiting for Archivist to finish working on this library…" : "Looking for folders that were left behind…"} />
      ) : empty ? (
        <EmptyState compact icon={<FolderCheck size={26} />} title="No folders to clean up">
          Organize left no folder behind.
        </EmptyState>
      ) : (
        <div className="left">
          {skipped.length > 0 && (
            <details className="left__skipped">
              <summary>
                <TriangleAlert size={14} aria-hidden /> {skipped.length === 1 ? "1 was left where it is" : `${skipped.length.toLocaleString()} were left where they are`}
              </summary>
              <ul>
                {skipped.slice(0, 200).map((s) => (
                  <li key={s.path}>
                    {showPath(s.path)}: {s.message}
                  </li>
                ))}
              </ul>
            </details>
          )}
          <div className="left__bar">
            <Segmented
              label="Which folders"
              value={tab}
              onChange={setTab}
              options={[
                { value: "safe", label: `Nothing to lose (${groups.safe.length.toLocaleString()})` },
                { value: "notes", label: `Download notes (${groups.notes.length.toLocaleString()})` },
                { value: "kept", label: `Something else (${groups.kept.length.toLocaleString()})` },
              ]}
            />
            <SearchField value={filter} onChange={setFilter} placeholder="Filter by name" aria-label="Filter by name" />
          </div>
          <div className="left__about">
            <p className="muted">
              {tab === "safe"
                ? "Empty, or only holding system files and copies of files that stay in your library."
                : tab === "notes"
                  ? "Small files that came with a download. Look at a note once, and tick it for every folder it is in."
                  : "These folders stay. Look through them, and tick single files you don’t need. If subtitles are left, run Organize first: it brings them to their movie."}
            </p>
            {tab === "notes" && (
              <Segmented
                size="sm"
                label="Show"
                value={byNote ? "note" : "folder"}
                onChange={(v) => setByNote(v === "note")}
                options={[
                  { value: "note", label: "By note" },
                  { value: "folder", label: "By folder" },
                ]}
              />
            )}
          </div>
          {tab === "notes" && byNote ? (
            <Panes
              key="by-note"
              items={shownNotes}
              id={(n) => n.key}
              all={{ checked: shownNotes.filter((n) => okNotes.has(n.key)).length, set: (on) => judge(shownNotes, on) }}
              check={(n) => ({ on: okNotes.has(n.key), set: (on) => judge([n], on), label: `${basename(n.file.path)} can go` })}
              row={(n) => ({ icon: <FileText size={14} />, name: basename(n.file.path), detail: `In ${plural(n.folders.length, "folder")} · ${formatBytes(n.file.size)}` })}
              pane={(n) => <NotePane note={n} chosen={chosen} />}
            />
          ) : (
            <Panes
              key={tab}
              items={shown}
              id={(f) => f.path}
              all={tab === "kept" ? undefined : { checked: count(shown), set: (on) => tick(shown.map((f) => f.path), on) }}
              check={tab === "kept" ? undefined : (f) => ({ on: chosen.has(f.path), set: (on) => tick([f.path], on), label: `Clean up ${showPath(f.path)}` })}
              row={(f) => {
                const n = f.files.filter((x) => files.has(`${f.path}/${x.path}`)).length;
                const what = f.files.length ? `${plural(f.files.length, "file")} · ${formatBytes(f.bytes)}` : "Empty";
                return { icon: <Folder size={14} />, name: showPath(f.path), detail: n ? `${what} · ${n.toLocaleString()} ticked` : what };
              }}
              pane={(f) => <FolderPane folder={f} pick={tab === "kept" ? { files, set: tickFile } : undefined} />}
            />
          )}
        </div>
      )}
      <Dialog
        open={asking}
        onOpenChange={(o) => !o && setAsking(false)}
        size="sm"
        title={`Move ${picked} to the ${BIN}?`}
        footer={
          <>
            <Button variant="secondary" onClick={() => setAsking(false)} data-autofocus>
              Cancel
            </Button>
            <div className="spacer" />
            <Button variant="primary" onClick={clean}>
              Move to the {BIN}
            </Button>
          </>
        }
      >
        <ul className="left__sum">
          {count(groups.safe) > 0 && <li>{plural(count(groups.safe), "folder")} with nothing to lose</li>}
          {count(groups.notes) > 0 && <li>{plural(count(groups.notes), "folder")} with download notes</li>}
          {files.size > 0 && <li>{plural(files.size, "single file")} you ticked</li>}
        </ul>
        <p className="muted">What changed since you looked, or can’t go to the {BIN}, stays where it is.</p>
      </Dialog>
    </Dialog>
  );
}

interface Check {
  on: boolean;
  set: (on: boolean) => void;
  label: string;
}

/** A list with ticks on the left (arrow keys move, Space ticks), the current one on the right. */
function Panes<T>({
  items,
  id,
  all,
  check,
  row,
  pane,
}: {
  items: T[];
  id: (t: T) => string;
  all?: { checked: number; set: (on: boolean) => void };
  check?: (t: T) => Check;
  row: (t: T) => { icon: ReactNode; name: string; detail: string };
  pane: (t: T) => ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [current, setCurrent] = useState<string | null>(null);
  const at = Math.max(0, items.findIndex((t) => id(t) === current));
  const v = useVirtualizer({ count: items.length, getScrollElement: () => ref.current, estimateSize: () => 48, getItemKey: (i) => id(items[i]), overscan: 10 });

  const onKey = (e: KeyboardEvent) => {
    if (e.key === " " && check && !(e.target instanceof HTMLInputElement)) {
      e.preventDefault();
      const c = check(items[at]);
      c.set(!c.on);
      return;
    }
    const to = e.key === "ArrowDown" ? at + 1 : e.key === "ArrowUp" ? at - 1 : e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : -1;
    if (to < 0 || to >= items.length) return;
    e.preventDefault();
    setCurrent(id(items[to]));
    v.scrollToIndex(to);
    requestAnimationFrame(() => ref.current?.querySelector<HTMLElement>(`[data-at="${to}"]`)?.focus());
  };

  if (!items.length) return <p className="left__none muted">Nothing here.</p>;
  return (
    <div className="left__panes">
      <div className="left__side">
        {all && (
          <label className="left__all">
            <input
              type="checkbox"
              className="org__check"
              checked={all.checked === items.length}
              ref={(el) => {
                if (el) el.indeterminate = all.checked > 0 && all.checked < items.length;
              }}
              onChange={() => all.set(all.checked < items.length)}
            />
            Tick all {items.length.toLocaleString()}
          </label>
        )}
        <div className="left__list" ref={ref} onKeyDown={onKey}>
          <ul role="list" style={{ height: v.getTotalSize() }}>
            {v.getVirtualItems().map((r) => {
              const item = items[r.index];
              const { icon, name, detail } = row(item);
              const c = check?.(item);
              return (
                <li key={r.key} className={r.index === at ? "left__row is-current" : "left__row"} style={{ transform: `translateY(${r.start}px)` }}>
                  {c && <input type="checkbox" className="org__check" checked={c.on} onChange={(e) => c.set(e.target.checked)} aria-label={c.label} tabIndex={-1} />}
                  <button type="button" data-at={r.index} tabIndex={r.index === at ? 0 : -1} aria-current={r.index === at} onClick={() => setCurrent(id(item))}>
                    {icon}
                    <span className="left__text">
                      <Truncate>{name}</Truncate>
                      <span className="muted">{detail}</span>
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      </div>
      <div className="left__pane" key={id(items[at])}>
        {pane(items[at])}
      </div>
    </div>
  );
}

const WHY_BOUND = {
  item: "In your library. Take it out there if you don’t want it.",
  online: "Online only, so it can’t be moved.",
  link: "A link, so it can’t be moved.",
};

function aboutFile(f: LeftoverFile): string {
  if (f.kind === "copy" && f.copyOf) return `Identical to ${showPath(f.copyOf)}, which stays`;
  if (f.kind === "system") return "Made by the system";
  if (f.kind === "clutter") return "Came with a download";
  return "";
}

/** The files of a folder, and what the current one looks like. `pick`: single files can be ticked. */
function FolderPane({ folder, pick }: { folder: LeftoverFolder; pick?: { files: ReadonlySet<string>; set: (path: string, on: boolean) => void } }) {
  const [current, setCurrent] = useState(folder.files[0]?.path ?? null);
  const file = folder.files.find((f) => f.path === current) ?? folder.files[0];
  return (
    <>
      <PaneHead title={showPath(folder.path)} folder={folder.path} />
      {!folder.files.length && <p className="muted">There is no file in this folder.</p>}
      <ul role="list" className="left__files">
        {folder.files.map((f) => {
          const path = `${folder.path}/${f.path}`;
          const about = pick ? (f.bound ? WHY_BOUND[f.bound] : "") : aboutFile(f);
          return (
            <li key={f.path} className={f === file ? "is-current" : undefined}>
              {pick && <input type="checkbox" className="org__check" disabled={!!f.bound} checked={pick.files.has(path)} onChange={(e) => pick.set(path, e.target.checked)} aria-label={`Move ${f.path} to the ${BIN}`} />}
              <button type="button" aria-current={f === file} onClick={() => setCurrent(f.path)}>
                <File size={14} aria-hidden />
                <span className="left__text">
                  <span className="left__name">{f.path}</span>
                  {about && <span className="muted">{about}</span>}
                </span>
                <span className="muted">{formatBytes(f.size)}</span>
              </button>
            </li>
          );
        })}
      </ul>
      {file && <Preview key={file.path} path={`${folder.path}/${file.path}`} />}
    </>
  );
}

/** One note, and every folder it is in. */
function NotePane({ note, chosen }: { note: Note; chosen: ReadonlySet<string> }) {
  const others = note.folders.filter((f) => notesOf(f).length > 1 && !chosen.has(f.path)).length;
  return (
    <>
      <PaneHead title={basename(note.file.path)} folder={note.folders[0].path} />
      <Preview path={note.path} />
      <details>
        <summary>In {plural(note.folders.length, "folder")}</summary>
        <ul className="left__where">
          {note.folders.slice(0, 500).map((f) => (
            <li key={f.path}>{showPath(f.path)}</li>
          ))}
          {note.folders.length > 500 && <li>and {(note.folders.length - 500).toLocaleString()} more</li>}
        </ul>
      </details>
      {others > 0 && <p className="muted">{others === 1 ? "1 of them holds" : `${others.toLocaleString()} of them hold`} other notes too, and {others === 1 ? "is" : "are"} ticked once you tick those as well.</p>}
    </>
  );
}

function PaneHead({ title, folder }: { title: string; folder: string }) {
  return (
    <div className="left__head">
      <h3>{title}</h3>
      <Button size="sm" variant="secondary" icon={<FolderOpen size={14} />} onClick={() => api.openFolder(folder).catch(failed("Couldn’t open the folder"))}>
        Open folder
      </Button>
    </div>
  );
}

function Preview({ path }: { path: string }) {
  const [preview, setPreview] = useState<LeftoverPreview | null>(null);
  useEffect(() => {
    let alive = true;
    api
      .leftoversPreview(path)
      .then((p) => alive && setPreview(p))
      .catch(() => alive && setPreview({ kind: "none" }));
    return () => {
      alive = false;
    };
  }, [path]);
  if (!preview) return null;
  if (preview.kind === "image") return <img className="left__image" src={preview.url} alt={basename(path)} />;
  if (preview.kind === "none") return <p className="left__none muted">No preview for this file.</p>;
  return (
    <pre className="left__preview" tabIndex={0} aria-label={`Text of ${basename(path)}`}>
      {preview.text || "(empty)"}
      {preview.cut && "\n…"}
    </pre>
  );
}
