import { BookOpen, ChevronRight, Cloud, CloudDownload, ExternalLink, FileText, FolderSearch, HelpCircle, PanelRightClose, Pencil, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { api, type CoverChoice, type FileEntry, type Item, type ReadingStatus } from "../../api";
import { applyReading, useReader } from "../../state/reader";
import { invalidateLibrary, useAssignPath, useItem } from "../../api/queries";
import { basename, clueStrength, clueText, coverSeed, dirname, fieldLabel, formatBytes, formatNote, itemSubtitle, sourceLabel, statusOf } from "../../lib/format";
import { BUSY_HINT, fileManager, useBusy, useUI } from "../../state/store";
import { Badge, Button, Cover, EmptyState, IconButton, Loading, Segmented, toast, Truncate } from "../../ui";
import { HierarchyPicker } from "../review/HierarchyPicker";
import { askCloud, useDownloadFraction } from "../../state/cloud";
import { downloadItemLabel, freeUpItemLabel, USE_FINDER } from "../../lib/cloud";
import { AskLookupsButton } from "./AskLookups";
import { About } from "./About";

const ROLE_LABEL: Record<string, string> = { "alt-format": "Other format", supplement: "Extra", extra: "Extra" };

export function Inspector() {
  const uid = useUI((s) => s.selectedUid);
  const toggle = useUI((s) => s.toggleInspector);
  const item = useItem(uid);

  return (
    <div className="inspector">
      <div className="inspector__bar">
        <span className="inspector__bar-title">Details</span>
        <IconButton label="Hide details" icon={<PanelRightClose size={16} />} size="sm" onClick={() => toggle(false)} />
      </div>
      <div className="inspector__scroll">
        {!uid ? (
          <EmptyState compact icon={<FileText size={24} />} title="Nothing selected">
            Select an item to see where it lives, its files, and why it was put there.
          </EmptyState>
        ) : item.isLoading ? (
          <Loading />
        ) : item.isError ? (
          <EmptyState compact icon={<TriangleAlert size={24} />} title="Couldn't load details">
            {String(item.error)}
          </EmptyState>
        ) : item.data ? (
          <InspectorBody item={item.data} />
        ) : null}
      </div>
    </div>
  );
}

function InspectorBody({ item }: { item: Item }) {
  const go = useUI((s) => s.go);
  const busy = useBusy();
  const assign = useAssignPath();
  const [picking, setPicking] = useState(false);
  const status = statusOf(item.status);

  return (
    <div className="insp" key={item.uid}>
      <div className="insp__hero">
        <Cover title={item.title} seed={coverSeed(item)} cover={item} size="lg" />
      </div>
      <CoverSource item={item} />
      <div className="insp__titles">
        <h2 className="insp__title" data-selectable>{item.title}</h2>
        {itemSubtitle(item) && <p className="insp__sub">{itemSubtitle(item)}</p>}
        <div className="insp__badges">
          <Badge tone={status.tone}>{status.label}</Badge>
          {item.duplicate && <Badge tone="warning">Duplicate</Badge>}
          {item.missing && <Badge tone="danger">File missing</Badge>}
          {item.onlineOnly && !item.missing && <Badge icon={<Cloud size={12} />}>Online only</Badge>}
        </div>
      </div>
      {item.onlineOnly && !item.missing && <OnlineOnly item={item} />}
      {item.readKind && !item.missing && <ReadButton item={item} />}

      <section className="insp__section">
        <div className="insp__section-head">
          <h3>{item.status === "proposed" ? "Suggested place" : "Place in library"}</h3>
          {item.path.length > 0 && (
            <button type="button" className="link insp__change" disabled={busy || assign.isPending} title={busy ? BUSY_HINT : undefined} onClick={() => setPicking(true)}>
              Change…
            </button>
          )}
        </div>
        {item.path.length ? (
          <div className="crumbs" aria-label="Location in library">
            {item.path.map((n, i) => (
              <span key={n.id} className="crumbs__part">
                {i > 0 && <ChevronRight size={12} className="crumbs__sep" aria-hidden />}
                <button type="button" className="chip" onClick={() => go({ kind: "node", id: n.id })} title={`Show everything in ${n.name}`}>
                  {n.name}
                </button>
              </span>
            ))}
          </div>
        ) : (
          <>
            <p className="insp__muted">Not sorted yet.</p>
            {/* Items analysis couldn't place can still get a place (F3). */}
            <Button
              size="sm"
              variant="secondary"
              icon={<Pencil size={14} />}
              disabled={busy || assign.isPending}
              title={busy ? BUSY_HINT : undefined}
              onClick={() => setPicking(true)}
            >
              Choose a place…
            </Button>
          </>
        )}
        {(item.status === "inbox" || item.status === "proposed") && !item.onlineOnly && (
          <div className="insp__ask">
            <AskLookupsButton scope={{ kind: "items", uids: [item.uid] }} count={1} single size="sm" />
          </div>
        )}
      </section>
      <HierarchyPicker
        open={picking}
        onOpenChange={setPicking}
        current={item.path}
        title={`Where does “${item.title}” belong?`}
        onPick={(pick) => {
          setPicking(false);
          assign.mutate(
            { uid: item.uid, names: pick.path },
            {
              onSuccess: () => toast({ tone: "success", title: `Placed in ${pick.path.join(" › ")}`, description: item.status === "filed" ? "The files move when you organize again." : "Files move when you organize." }),
              onError: (e) => toast({ tone: "error", title: "Couldn't save that", description: String(e) }),
            },
          );
        }}
      />

      <ReadingSection item={item} />

      <About item={item} />

      <section className="insp__section">
        <h3>{item.files.length === 1 ? "File" : `Files (${item.files.length})`}</h3>
        <ul className="files" role="list">
          {item.files.map((f) => (
            <FileRow key={f.hash + f.path} file={f} />
          ))}
        </ul>
        <FreeUp item={item} />
      </section>

      {item.signals.length > 0 && <WhyHere item={item} />}
    </div>
  );
}

/**
 * The file's own cover or the online one: offered whenever an online cover exists (a look-up
 * downloads one only for books whose file has no cover of its own).
 */
function CoverSource({ item }: { item: Item }) {
  const busy = useBusy();
  const [saving, setSaving] = useState(false);
  const c = item.cover;
  if (!c?.online) return null;
  const usingOnline = c.shown === "online";
  const next: CoverChoice = usingOnline ? "file" : "online";
  const change = () => {
    setSaving(true);
    api
      .itemSetCover(item.uid, next)
      .then(() => invalidateLibrary())
      .catch((e) => toast({ tone: "error", title: "Couldn't change the cover", description: String(e) }))
      .finally(() => setSaving(false));
  };
  const note = usingOnline ? "Cover from Open Library" : c.file ? "The file's own cover" : "The file has no cover";
  return (
    <p className="insp__cover-source">
      <span>{note}</span>
      <button type="button" className="link" disabled={busy || saving} title={busy ? BUSY_HINT : undefined} onClick={change}>
        {usingOnline ? "Use the file's cover" : "Use online cover"}
      </button>
    </p>
  );
}

/** Online-only: what that means, and "Download (240 MB)" where Archivist can ask the cloud app for it. */
function OnlineOnly({ item }: { item: Item }) {
  const fraction = useDownloadFraction(item.uid);
  const bytes = item.cloud.download;
  return (
    <div className="insp__cloud">
      <Cloud size={14} aria-hidden className="insp__cloud-icon" />
      <div className="insp__cloud-body">
        <span>
          {bytes != null
            ? "Online only: it’s in your cloud, not on this computer yet."
            : "Online only: make it available offline in your cloud app to include it."}
        </span>
        {bytes != null && (
          <Button
            size="sm"
            variant="secondary"
            icon={<CloudDownload size={14} />}
            disabled={fraction != null}
            onClick={() => askCloud("download", { kind: "items", uids: [item.uid] }, item.title)}
          >
            {fraction != null ? `Downloading… ${Math.round(fraction * 100)}%` : downloadItemLabel(bytes)}
          </Button>
        )}
      </div>
    </div>
  );
}

/** "Free up space (240 MB)" for an item on this computer inside a cloud folder that supports it. */
function FreeUp({ item }: { item: Item }) {
  if (item.onlineOnly || item.missing) return null;
  if (item.cloud.freeUp != null)
    return (
      <div className="insp__free-up">
        <Button size="sm" variant="ghost" icon={<Cloud size={14} />} onClick={() => askCloud("free-up", { kind: "items", uids: [item.uid] }, item.title)}>
          {freeUpItemLabel(item.cloud.freeUp)}
        </Button>
      </div>
    );
  if (item.cloud.useFinder) return <p className="insp__muted insp__free-up">{USE_FINDER}</p>;
  return null;
}

/** "Read" (or "Continue reading") opens the item in the reader. */
function ReadButton({ item }: { item: Item }) {
  const open = useReader((s) => s.open);
  const started = item.reading === "reading" && (item.progress ?? 0) > 0;
  if (item.onlineOnly)
    return (
      <div className="insp__read">
        <Button icon={<BookOpen size={15} />} disabled>
          Read
        </Button>
        <span className="insp__muted">Download it to read it.</span>
      </div>
    );
  return (
    <div className="insp__read">
      <Button variant="primary" icon={<BookOpen size={15} />} onClick={() => open(item)} shortcut="↵">
        {started ? "Continue reading" : "Read"}
      </Button>
      {started && <span className="insp__muted">{Math.round((item.progress ?? 0) * 100)}% read</span>}
    </div>
  );
}

const READING_OPTIONS: { value: ReadingStatus; label: string }[] = [
  { value: "unmarked", label: "Not started" },
  { value: "reading", label: "Reading" },
  { value: "read", label: "Read" },
];

/** The reading status; the reader moves it on by itself, and it can be changed here. */
function ReadingSection({ item }: { item: Item }) {
  const [saving, setSaving] = useState(false);
  const change = (reading: ReadingStatus) => {
    if (reading === item.reading) return;
    setSaving(true);
    applyReading(item.uid, { reading });
    api
      .itemSetReading(item.uid, reading)
      .then((r) => applyReading(item.uid, { reading: r.reading }))
      .catch((e) => {
        applyReading(item.uid, { reading: item.reading });
        toast({ tone: "error", title: "Couldn't save that", description: String(e) });
      })
      .finally(() => setSaving(false));
  };
  return (
    <section className="insp__section" aria-busy={saving || undefined}>
      <h3>Reading</h3>
      <Segmented label="Reading status" size="sm" value={item.reading} onChange={change} options={READING_OPTIONS} />
    </section>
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
          {file.role !== "main" && <span className="file__role">{ROLE_LABEL[file.role]}</span>}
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
              <span aria-hidden>·</span>
              <Truncate>{dirname(file.path) || "Library folder"}</Truncate>
            </>
          )}
        </div>
      </div>
      <div className="file__actions">
        <IconButton label={cloud ? "Open (downloads it)" : "Open"} icon={<ExternalLink size={15} />} size="sm" disabled={missing} onClick={() => run(api.openPath)} />
        <IconButton label={`Show in ${fileManager}`} icon={<FolderSearch size={15} />} size="sm" disabled={missing} onClick={() => run(api.revealPath)} />
      </div>
    </li>
  );
}

function WhyHere({ item }: { item: Item }) {
  const [open, setOpen] = useState(false);
  return (
    <section className="insp__section">
      <button type="button" className="disclosure" aria-expanded={open} onClick={() => setOpen(!open)}>
        <ChevronRight size={14} className="disclosure__chev" />
        <HelpCircle size={14} />
        <span>Why here?</span>
      </button>
      {open && (
        <div className="why">
          <p className="insp__muted">
            {item.status === "proposed" ? "Archivist suggested this place because of these clues. Stronger clues count for more." : "What Archivist reads from this file’s name and folder."}
          </p>
          <ul role="list">
            {item.signals.map((s, i) => {
              const strength = clueStrength(s.confidence);
              const tone = s.confidence >= 0.85 ? "success" : s.confidence >= 0.6 ? "primary" : "warning";
              return (
                <li key={i} className="why__row">
                  <div className="why__text">
                    <span data-selectable>{clueText(s)}</span>
                    <span className="why__source">{sourceLabel(s.source)}</span>
                  </div>
                  <span className={`why__conf why__conf--${tone}`} title={`${fieldLabel(s.key)}: ${s.value}`}>
                    {strength.replace(" clue", "")}
                  </span>
                </li>
              );
            })}
          </ul>
        </div>
      )}
    </section>
  );
}
