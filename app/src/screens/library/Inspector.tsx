import { ChevronRight, Cloud, ExternalLink, FileText, FolderSearch, HelpCircle, PanelRightClose, Pencil, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { api, type FileEntry, type Item } from "../../api";
import { useAssignPath, useItem } from "../../api/queries";
import { basename, clueStrength, clueText, coverSeed, dirname, fieldLabel, formatBytes, itemSubtitle, sourceLabel, STATUS } from "../../lib/format";
import { BUSY_HINT, fileManager, useBusy, useUI } from "../../state/store";
import { Badge, Button, Cover, EmptyState, IconButton, Loading, toast, Truncate } from "../../ui";
import { HierarchyPicker } from "../review/HierarchyPicker";
import { AskLookupsButton } from "./AskLookups";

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
  const status = STATUS[item.status];
  const fields = Object.entries(item.fields).filter(([k, v]) => v && k !== "series" && k !== "publisher" && k !== "system" && k !== "edition" && k !== "category" && k !== "product");

  return (
    <div className="insp" key={item.uid}>
      <div className="insp__hero">
        <Cover title={item.title} seed={coverSeed(item)} cover={item} size="lg" />
      </div>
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
      {item.onlineOnly && !item.missing && (
        <p className="insp__cloud">
          <Cloud size={14} aria-hidden className="insp__cloud-icon" />
          <span>Online only — make it available offline in Dropbox (or your cloud app) to include it.</span>
        </p>
      )}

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

      {fields.length > 0 && (
        <section className="insp__section">
          <h3>Info</h3>
          <dl className="insp__fields">
            {fields.map(([k, v]) => (
              <div key={k}>
                <dt>{fieldLabel(k)}</dt>
                <dd data-selectable>{v}</dd>
              </div>
            ))}
          </dl>
        </section>
      )}

      {item.tags.length > 0 && (
        <section className="insp__section">
          <h3>Tags</h3>
          <div className="insp__tags">
            {item.tags.map((t) => (
              <button key={t.id} type="button" className="chip chip--soft" onClick={() => go({ kind: "node", id: t.id })}>
                {t.name}
              </button>
            ))}
          </div>
        </section>
      )}

      <section className="insp__section">
        <h3>{item.files.length === 1 ? "File" : `Files (${item.files.length})`}</h3>
        <ul className="files" role="list">
          {item.files.map((f) => (
            <FileRow key={f.hash + f.path} file={f} />
          ))}
        </ul>
      </section>

      {item.signals.length > 0 && <WhyHere item={item} />}
    </div>
  );
}

function FileRow({ file }: { file: FileEntry }) {
  const missing = file.state === "missing";
  // Online-only: opening it makes the cloud app download it; showing it in the folder doesn't.
  const cloud = file.state === "pending";
  const run = (fn: (p: string) => Promise<void>) => fn(file.path).catch((e) => toast({ tone: "error", title: "Couldn't do that", description: String(e) }));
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
