import { ChevronRight, Cloud, CloudDownload, FileQuestion, FileText, HelpCircle, PanelRightClose, PanelRightOpen, Pencil, Trash2, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { api, type CoverChoice, type Item, type ItemLink, type ReadingStatus } from "../../api";
import { applyReading, canRead, loadedItems } from "../../state/reader";
import { invalidateLibrary, useAssignPath, useItem, useUnplace } from "../../api/queries";
import { clueStrength, clueText, coverSeed, fieldLabel, formatBytes, hasReading, isVideo, itemLabel, plural, readingWords, sourceLabel, statusOf } from "../../lib/format";
import { BUSY_HINT, mod, useBusy, useUI } from "../../state/store";
import { Badge, Button, Cover, EmptyState, IconButton, Loading, Segmented, toast } from "../../ui";
import { HierarchyPicker } from "../review/HierarchyPicker";
import { askCloud, useDownloadFraction } from "../../state/cloud";
import { downloadItemLabel, freeUpItemLabel, USE_FINDER } from "../../lib/cloud";
import { AskLookupsButton } from "./AskLookups";
import { About } from "./About";
import { ItemFiles } from "./ItemFiles";
import { askRemoveMissing } from "./RemoveMissing";
import { SelectionActions } from "./CloudActions";
import { openAction, openItem } from "./openItem";
import { areVideos } from "./ReadMark";

export function Inspector() {
  const uid = useUI((s) => s.selectedUid);
  const selection = useUI((s) => s.selection);
  const toggle = useUI((s) => s.toggleInspector);
  const item = useItem(uid);

  return (
    <div className="inspector">
      <div className="inspector__bar">
        <span className="inspector__bar-title">Details</span>
        <IconButton label="Collapse details" shortcut={`${mod}I`} icon={<PanelRightClose size={16} />} size="sm" onClick={() => toggle(false)} />
      </div>
      <div className="inspector__scroll">
        {selection.length > 1 ? (
          <SelectionDetails uids={selection} />
        ) : !uid ? (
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

/** The Details panel collapsed: a thin strip on the right with the button that expands it. */
export function InspectorStrip() {
  const toggle = useUI((s) => s.toggleInspector);
  return (
    <div className="inspector-strip">
      <IconButton label="Show details" shortcut={`${mod}I`} icon={<PanelRightOpen size={16} />} size="sm" onClick={() => toggle(true)} />
    </div>
  );
}

function InspectorBody({ item }: { item: Item }) {
  const go = useUI((s) => s.go);
  const busy = useBusy();
  const assign = useAssignPath();
  const unplace = useUnplace();
  const [picking, setPicking] = useState(false);
  const status = statusOf(item.status);
  const organize = useUI((s) => s.library?.organize ?? false);
  const label = itemLabel(item, useUI((s) => s.library?.kind));

  return (
    <div className="insp" key={item.uid}>
      <div className="insp__hero">
        <Cover title={item.title} seed={coverSeed(item)} cover={item} size="lg" />
      </div>
      <CoverSource item={item} />
      <div className="insp__titles">
        <h2 className="insp__title" data-selectable>{label.title}</h2>
        {label.subtitle && <p className="insp__sub">{label.subtitle}</p>}
        <div className="insp__badges">
          {/* Where it stands with organizing: nothing to say while files stay where they are. */}
          {organize && <Badge tone={status.tone}>{status.label}</Badge>}
          {item.duplicate && <Badge tone="warning">Duplicate</Badge>}
          {item.missing && <Badge tone="danger">File missing</Badge>}
          {item.onlineOnly && !item.missing && <Badge icon={<Cloud size={12} />}>Online only</Badge>}
        </div>
      </div>
      {item.onlineOnly && !item.missing && <OnlineOnly item={item} />}
      {item.missing && <MissingNote item={item} />}
      {!item.missing && <OpenButton item={item} />}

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
                <button type="button" className="chip" onClick={() => go({ kind: "node", path: item.path.slice(0, i + 1).map((p) => p.id) })} title={`Show everything in ${n.name}`}>
                  {n.name}
                </button>
              </span>
            ))}
          </div>
        ) : (
          <>
            <p className="insp__muted">
              {item.status === "kept" ? "Its folder is left as it is, so Archivist doesn’t suggest a place for it." : "Not sorted yet."}
            </p>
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
        {item.matched && (
          <p className="insp__muted">
            Matched automatically.{" "}
            <button
              type="button"
              className="link"
              disabled={busy || unplace.isPending}
              title={busy ? BUSY_HINT : undefined}
              onClick={() =>
                unplace.mutate([item.uid], {
                  onSuccess: () => toast({ tone: "success", title: "Taken back", description: "Archivist won’t match it there again. Choose its place yourself, or leave it unsorted." }),
                  onError: (e) => toast({ tone: "error", title: "Couldn't undo that", description: String(e) }),
                })
              }
            >
              That’s wrong
            </button>
          </p>
        )}
      </section>
      {/* Filed items too: they keep their place, and can get tags and a cover. */}
      {!item.onlineOnly && !item.missing && (
        <div className="insp__ask">
          <AskLookupsButton scope={{ kind: "items", uids: [item.uid] }} count={1} single size="sm" />
        </div>
      )}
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
              onSuccess: () => toast({ tone: "success", title: `Placed in ${pick.path.join(" › ")}`, description: !organize ? undefined : item.status === "filed" ? "The files move when you organize again." : "Files move when you organize." }),
              onError: (e) => toast({ tone: "error", title: "Couldn't save that", description: String(e) }),
            },
          );
        }}
      />

      {hasReading(item) && <ReadingSection item={item} />}

      <About item={item} />

      {(item.partOf || item.parts.length > 0) && <Parts item={item} />}

      <section className="insp__section">
        <ItemFiles item={item} />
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
  const note = usingOnline ? (isVideo(item) ? "Poster from TMDB" : "Cover from Open Library") : c.file ? "The file's own cover" : "The file has no cover";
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

/**
 * The product a map, token sheet or handout belongs to, and a product's own parts (design §6.5):
 * each opens in Details.
 */
function Parts({ item }: { item: Item }) {
  const select = useUI((s) => s.select);
  const link = (l: ItemLink) => (
    <button type="button" className="chip insp__part" onClick={() => select(l.uid)} title={`Show “${l.title}”`}>
      <span className="insp__part-title">{l.title}</span>
      {l.itemType && <span className="insp__part-type">{l.itemType}</span>}
    </button>
  );
  return (
    <section className="insp__section">
      {item.partOf && (
        <>
          <h3>Part of</h3>
          <div className="insp__parts">{link(item.partOf)}</div>
        </>
      )}
      {item.parts.length > 0 && (
        <>
          <h3>Maps and extras</h3>
          <div className="insp__parts">
            {item.parts.map((p) => (
              <span key={p.uid}>{link(p)}</span>
            ))}
          </div>
        </>
      )}
    </section>
  );
}

/** A file of this item is gone from disk: Archivist can forget it ("Remove from library…"). */
function MissingNote({ item }: { item: Item }) {
  const busy = useBusy();
  return (
    <div className="insp__cloud">
      <FileQuestion size={14} aria-hidden className="insp__cloud-icon" />
      <div className="insp__cloud-body">
        <span>Not in the library folder any more: moved or deleted outside Archivist. If it comes back, the next scan finds it.</span>
        <Button
          size="sm"
          variant="secondary"
          icon={<Trash2 size={14} />}
          disabled={busy}
          title={busy ? BUSY_HINT : undefined}
          onClick={() => askRemoveMissing({ uids: [item.uid], count: 1, title: item.title })}
        >
          Remove from library…
        </Button>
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

/** The main button: Read (or Continue reading) in the reader, Play in the user's video player, Open in another app. */
function OpenButton({ item }: { item: Item }) {
  const action = openAction(item);
  if (item.onlineOnly)
    return (
      <div className="insp__read">
        <Button icon={action.icon} disabled>
          {action.label}
        </Button>
        <span className="insp__muted">{action.offline}</span>
      </div>
    );
  if (!item.files.length) return null;
  const started = canRead(item) && item.reading === "reading" && (item.progress ?? 0) > 0;
  return (
    <div className="insp__read">
      <Button variant="primary" icon={action.icon} title={action.hint} onClick={() => openItem(item)} shortcut="↵">
        {action.label}
      </Button>
      {started && <span className="insp__muted">{Math.round((item.progress ?? 0) * 100)}% read</span>}
    </div>
  );
}

const STATUS_ORDER: ReadingStatus[] = ["unmarked", "reading", "read"];

/** Several items selected: how many, how large, and what can be done with all of them. */
function SelectionDetails({ uids }: { uids: string[] }) {
  const items = loadedItems(uids);
  const bytes = items.reduce((n, i) => n + i.size, 0);
  const video = areVideos(items, false);
  const words = readingWords(video);
  const counts = STATUS_ORDER.map((s) => ({ s, n: items.filter((i) => hasReading(i) && i.reading === s).length })).filter((c) => c.n > 0);
  return (
    <div className="insp">
      <div className="insp__stack" aria-hidden>
        {items.slice(0, 4).map((i) => (
          <Cover key={i.uid} title={i.title} seed={coverSeed(i)} cover={i} size="sm" />
        ))}
      </div>
      <div className="insp__titles">
        <h2 className="insp__title">{plural(uids.length, "item")} selected</h2>
        {items.length === uids.length && <p className="insp__sub">{formatBytes(bytes)} in all</p>}
        {counts.length > 0 && <p className="insp__sub">{counts.map((c) => `${c.n} ${words[c.s].toLowerCase()}`).join(" · ")}</p>}
      </div>
      <div className="insp__actions">
        <SelectionActions uids={uids} stretch />
      </div>
    </div>
  );
}

/** The reading status; the reader moves it on by itself, and it can be changed here. Videos play elsewhere: theirs is only set here. */
function ReadingSection({ item }: { item: Item }) {
  const [saving, setSaving] = useState(false);
  const video = isVideo(item);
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
      <h3>{video ? "Watching" : "Reading"}</h3>
      <Segmented
        label={video ? "Watched or not" : "Reading status"}
        size="sm"
        value={item.reading}
        onChange={change}
        options={STATUS_ORDER.map((value) => ({ value, label: readingWords(video)[value] }))}
      />
    </section>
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
