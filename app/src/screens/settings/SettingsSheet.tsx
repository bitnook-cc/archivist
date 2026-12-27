import { Archive, Bot, ChevronRight, EyeOff, FileSearch, FolderTree, GripVertical, Plus, Settings2, Shapes, Sparkles, Tag, Tags, X } from "lucide-react";
import { useEffect, useState, type DragEvent, type ReactNode } from "react";
import type { LibrarySettings } from "../../api";
import { api } from "../../api";
import { useBackups, useFacets, useFolders, usePresets, useSaveSettings, useSettings, useVersion } from "../../api/queries";
import { formatBytes, formatDate, isVideoLibrary, levelLabel, relativeTime, showPath } from "../../lib/format";
import { handleOutcome, whileSwitching } from "../../state/openFlow";
import { skippedText, useBusy } from "../../state/store";
import { useUpdate } from "../../state/updates";
import { PART_LABELS, presetMeta, renderTemplate, syncTemplate } from "../../lib/presets";
import { useUI } from "../../state/store";
import { Button, Dialog, DropdownMenu, ExamplePath, IconButton, Loading, Segmented, Switch, TextField, toast } from "../../ui";
import logo from "../../../app-icon.svg";
import { LookupsPane } from "./LookupsPane";
import { AssistantPane, TypesPane } from "./AssistantPane";
import { SearchPane } from "./SearchPane";
import { useIndexList } from "../../state/indexing";
import { TagsPane } from "./TagsPane";
import { LibraryFoldersField } from "./AdditionalFolders";
import { askDeleteLibrary } from "./DeleteLibrary";
import "./settings.css";

// Look-ups (tag providers) take effect right away, outside the draft: each one needs
// "Allow on this computer" (D1), and its definition lives in library.toml.
type Section = "general" | "folders" | "types" | "tags" | "ignore" | "lookups" | "assistant" | "search" | "backups";
const SECTIONS: { id: Section; label: string; icon: ReactNode }[] = [
  { id: "general", label: "General", icon: <Settings2 size={16} /> },
  { id: "folders", label: "Folder structure", icon: <FolderTree size={16} /> },
  { id: "types", label: "Types", icon: <Shapes size={16} /> },
  { id: "tags", label: "Tags", icon: <Tag size={16} /> },
  { id: "ignore", label: "Skipped files", icon: <EyeOff size={16} /> },
  { id: "lookups", label: "Look-ups", icon: <Sparkles size={16} /> },
  { id: "assistant", label: "Assistant", icon: <Bot size={16} /> },
  { id: "search", label: "Search inside files", icon: <FileSearch size={16} /> },
  { id: "backups", label: "Backups", icon: <Archive size={16} /> },
];

export function SettingsSheet() {
  const sheet = useUI((s) => s.sheet);
  const openSheet = useUI((s) => s.openSheet);
  const setLibrary = useUI((s) => s.setLibrary);
  const open = sheet === "settings";
  const settings = useSettings(open);
  const save = useSaveSettings();
  const version = useVersion();
  const [draft, setDraft] = useState<LibrarySettings | null>(null);
  // The section shown lives in the store, so Back and Forward can go through them (state/navigation.ts).
  const wanted = useUI((s) => s.settingsSection);
  // Videos have no text to search. The space the other libraries' indexes take can still be freed here.
  const video = isVideoLibrary(useUI((s) => s.library?.kind));
  const indexes = useIndexList(open && video);
  const sections = !video ? SECTIONS : SECTIONS.flatMap((s) => (s.id !== "search" ? [s] : indexes.data?.indexes.length ? [{ ...s, label: "Search indexes" }] : []));
  const section: Section = sections.some((x) => x.id === wanted) ? (wanted as Section) : "general";
  const setSection = (settingsSection: Section) => useUI.setState({ settingsSection });

  useEffect(() => {
    // A JSON copy: structuredClone needs Safari 15.4, the build targets Safari 15 (F9).
    if (open && settings.data) setDraft(JSON.parse(JSON.stringify(settings.data)) as LibrarySettings);
    if (!open) setDraft(null);
  }, [open, settings.data]);

  const dirty = !!draft && !!settings.data && JSON.stringify(draft) !== JSON.stringify(settings.data);
  // Back and Forward don't leave unsaved changes behind.
  useEffect(() => {
    useUI.setState({ settingsDirty: open && dirty });
  }, [open, dirty]);
  const update = (patch: Partial<LibrarySettings>) => setDraft((d) => (d ? { ...d, ...patch } : d));

  function onSave() {
    if (!draft) return;
    save.mutate(draft, {
      onSuccess: (info) => {
        setLibrary(info);
        toast({ tone: "success", title: "Settings saved" });
        openSheet(null);
      },
      onError: (e) => toast({ tone: "error", title: "Couldn’t save settings", description: String(e) }),
    });
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(o) => openSheet(o ? "settings" : null)}
      title="Library settings"
      size="xl"
      className="settings-dialog"
      footer={
        <>
          {dirty && <span className="settings__dirty">Unsaved changes</span>}
          <div className="spacer" />
          <Button variant="secondary" onClick={() => openSheet(null)}>Cancel</Button>
          <Button variant="primary" onClick={onSave} disabled={!dirty || !draft?.name.trim()} loading={save.isPending}>Save</Button>
        </>
      }
    >
      {!draft ? (
        settings.isError ? (
          <p className="muted settings__error">Couldn’t load settings: {String(settings.error)}</p>
        ) : (
          <Loading />
        )
      ) : (
        <div className="settings">
          <nav className="settings__nav" aria-label="Settings sections">
            {sections.map((s) => (
              <button
                key={s.id}
                type="button"
                className={["settings__nav-item", section === s.id && "is-active"].filter(Boolean).join(" ")}
                aria-current={section === s.id ? "page" : undefined}
                onClick={() => setSection(s.id)}
              >
                {s.icon}
                {s.label}
              </button>
            ))}
            <div className="settings__about">
              <img src={logo} alt="" width={20} height={20} />
              <span>
                Archivist
                {version.data && <span className="settings__version"> {version.data}</span>}
              </span>
              <UpdateCheck />
            </div>
          </nav>
          <div className="settings__pane">
            {section === "general" && <General draft={draft} update={update} />}
            {section === "folders" && <Folders draft={draft} update={update} />}
            {section === "types" && <TypesPane draft={draft} update={update} />}
            {section === "ignore" && <Ignore draft={draft} update={update} />}
            {section === "tags" && <TagsPane />}
            {section === "lookups" && <LookupsPane />}
            {section === "assistant" && <AssistantPane />}
            {section === "search" && <SearchPane spaceOnly={video} />}
            {section === "backups" && <Backups />}
          </div>
        </div>
      )}
    </Dialog>
  );
}

interface PaneProps {
  draft: LibrarySettings;
  update: (p: Partial<LibrarySettings>) => void;
}

function PaneHead({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <header className="pane__head">
      <h2>{title}</h2>
      {children && <p>{children}</p>}
    </header>
  );
}

function General({ draft, update }: PaneProps) {
  const presets = usePresets();
  const meta = presetMeta(draft.kind);
  const Icon = meta.icon;
  const kindLabel = presets.data?.find((p) => p.id === draft.kind)?.label ?? draft.kind;
  return (
    <div className="pane">
      <PaneHead title="General" />
      <TextField label="Library name" value={draft.name} onChange={(e) => update({ name: e.target.value })} error={!draft.name.trim() ? "Give your library a name." : undefined} />
      <div className="field">
        <span className="field__label">Kind of library</span>
        <div className="kv-card">
          <span className="kv-card__icon"><Icon size={16} /></span>
          <div>
            <strong>{kindLabel}</strong>
            <p className="muted">{meta.blurb}</p>
          </div>
        </div>
        <p className="field__hint">Set when the library was created. For another kind, delete this library (your files stay) and create it again.</p>
      </div>
      <LibraryFoldersField />
      <div className="field">
        <div className="settings__switch">
          <span className="field__label">Notice changes to your files</span>
          <Switch label="Notice changes to your files" checked={draft.watch} onChange={(watch) => update({ watch })} />
        </div>
        <p className="field__hint">
          {draft.watch
            ? "While the library is open, Archivist scans by itself shortly after files are added, changed or removed."
            : "Archivist scans when you open the library, and when you ask it to."}
        </p>
      </div>
      <div className="field">
        <span className="field__label">Organizing</span>
        <Segmented
          label="Organizing"
          value={draft.organize ? "on" : "off"}
          onChange={(v) => update({ organize: v === "on" })}
          options={[
            { value: "off", label: "Off" },
            { value: "on", label: "Suggest folders and organize" },
          ]}
        />
        <p className="field__hint">
          {draft.organize
            ? "Archivist suggests a place for every item. You review the suggestions, then organize when you’re ready."
            : "Archivist keeps a searchable list of your files and leaves them where they are. Turn this on whenever you want help sorting them."}
        </p>
      </div>
      {draft.organize && (
        <div className="field">
          <span className="field__label">When you organize</span>
          <Segmented
            label="When you organize"
            value={draft.filingMode}
            onChange={(v) => update({ filingMode: v })}
            options={[
              { value: "move", label: "Move files into folders" },
              { value: "catalog-only", label: "Only sort inside Archivist" },
            ]}
          />
          <p className="field__hint">
            {draft.filingMode === "move"
              ? "Files are moved on disk to match your folder structure. Everything can be undone."
              : "Files never move. The folders exist only inside Archivist."}
          </p>
        </div>
      )}
      <div className="field settings__delete">
        <span className="field__label">Delete library</span>
        <p className="field__hint">Archivist forgets this library and everything it knows about it. Your files and folders stay where they are.</p>
        <div>
          <Button variant="danger" onClick={askDeleteLibrary}>
            Delete Library…
          </Button>
        </div>
      </div>
    </div>
  );
}

/** The parts offered for file names, where they differ from a title, volume and year. */
const PART_TOKENS: Record<string, string[]> = {
  movies: ["title", "year", "cut", "quality", "part"],
  tv: ["code", "episode_title", "quality"],
};

function Folders({ draft, update }: PaneProps) {
  const [newLevel, setNewLevel] = useState("");
  const [dragIdx, setDragIdx] = useState<number | null>(null);
  const meta = presetMeta(draft.kind);
  const facets = useFacets();
  const tagLevels = draft.tagLevels ?? [];
  const groups = (facets.data ?? []).filter((f) => !f.derived);
  const groupLabel = (id: string) => groups.find((g) => g.id === id)?.label;
  const label = (l: string) => groupLabel(l) ?? levelLabel(l);
  const sample: Record<string, string> = { ...meta.sample };
  for (const l of draft.levels) if (!sample[l]) sample[l] = `My ${label(l)}`;
  const preview = renderTemplate(draft.template, sample);
  const parts = preview.path ? preview.path.split(" / ") : [];
  const partLabel = (t: string) => PART_LABELS[t] ?? label(t);
  const unusedGroups = groups.filter((g) => !draft.levels.includes(g.id));

  // Changing the folders keeps the path pattern in step, so the example updates right away.
  const setLevels = (levels: string[], tags: string[] = tagLevels.filter((t) => levels.includes(t))) =>
    update({ levels, tagLevels: tags, template: syncTemplate(draft.template, draft.levels, levels, [...new Set([...tagLevels, ...tags])]) });
  const move = (from: number, to: number) => {
    if (to < 0 || to >= draft.levels.length || from === to) return;
    const levels = [...draft.levels];
    const [x] = levels.splice(from, 1);
    levels.splice(to, 0, x);
    setLevels(levels);
  };
  const addLevel = () => {
    const id = newLevel.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    if (!id || draft.levels.includes(id)) return;
    // A name that is a tag group makes folders by those tags.
    setLevels([...draft.levels, id], groups.some((g) => g.id === id) ? [...tagLevels, id] : undefined);
    setNewLevel("");
  };
  const insert = (token: string) => update({ template: draft.template + token });

  return (
    <div className="pane">
      <PaneHead title="Folder structure">How Archivist arranges your files when you organize.</PaneHead>

      <div className="field">
        <span className="field__label">For example</span>
        {parts.length ? <ExamplePath parts={parts} size="lg" /> : <p className="muted">—</p>}
        {preview.missing.length > 0 && (
          <p className="tpl-preview__warn">
            Archivist doesn’t know what to put in for: {preview.missing.map(partLabel).join(", ")}
          </p>
        )}
      </div>

      <div className="field">
        <span className="field__label">Sorted into folders by</span>
        <ol className="levels" aria-label="Folders, from the outside in. Drag to change the order.">
          {draft.levels.map((l, i) => (
            <li
              key={l}
              className={["level", dragIdx === i && "is-dragging"].filter(Boolean).join(" ")}
              draggable
              onDragStart={(e: DragEvent) => {
                setDragIdx(i);
                e.dataTransfer.effectAllowed = "move";
              }}
              onDragOver={(e) => {
                e.preventDefault();
                if (dragIdx != null && dragIdx !== i) {
                  move(dragIdx, i);
                  setDragIdx(i);
                }
              }}
              onDragEnd={() => setDragIdx(null)}
            >
              {i > 0 && <ChevronRight size={13} className="level__sep" aria-hidden />}
              <span className={["level__chip", tagLevels.includes(l) && "level__chip--tag"].filter(Boolean).join(" ")} title={tagLevels.includes(l) ? `Folders by ${label(l)} tag` : undefined}>
                <GripVertical size={14} className="level__grip" aria-hidden />
                {tagLevels.includes(l) && <Tags size={12} className="level__tag-icon" aria-hidden />}
                <span
                  className="level__name"
                  tabIndex={0}
                  aria-label={`${label(l)}${tagLevels.includes(l) ? " (tags)" : ""}, folder ${i + 1} of ${draft.levels.length}. Use Alt and the arrow keys to move it.`}
                  onKeyDown={(e) => {
                    if (!e.altKey) return;
                    if (e.key === "ArrowLeft" || e.key === "ArrowUp") { e.preventDefault(); move(i, i - 1); }
                    if (e.key === "ArrowRight" || e.key === "ArrowDown") { e.preventDefault(); move(i, i + 1); }
                  }}
                >
                  {label(l)}
                </span>
                <button
                  type="button"
                  className="level__remove"
                  aria-label={`Remove ${label(l)}`}
                  onClick={() => setLevels(draft.levels.filter((x) => x !== l))}
                  disabled={draft.levels.filter((x) => !tagLevels.includes(x)).length <= 1 && !tagLevels.includes(l)}
                >
                  <X size={12} />
                </button>
              </span>
            </li>
          ))}
          <li className="level-add">
            <input
              aria-label="Add another folder, for example Genre"
              placeholder="Add another…"
              value={newLevel}
              onChange={(e) => setNewLevel(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), addLevel())}
            />
            <IconButton label="Add" icon={<Plus size={14} />} size="sm" onClick={addLevel} disabled={!newLevel.trim()} />
          </li>
          {unusedGroups.length > 0 && (
            <li className="level-add level-add--tags">
              <DropdownMenu
                align="start"
                trigger={
                  <button type="button" className="level-tag-pick">
                    <Tags size={13} aria-hidden /> Use tags as a folder…
                  </button>
                }
                items={[{ heading: "Make folders by" }, ...unusedGroups.map((g) => ({ label: g.label, onSelect: () => setLevels([...draft.levels, g.id], [...tagLevels, g.id]) }))]}
              />
            </li>
          )}
        </ol>
        <p className="field__hint">Outermost folder first. Drag to change the order.</p>
        {tagLevels.filter((t) => draft.levels.includes(t)).map((t) => (
          <p key={t} className="field__hint">
            Items with several {label(t)} tags go into the folder of the first one; items without one skip this folder.
          </p>
        ))}
      </div>

      <KeptFolders draft={draft} update={update} />

      <details className="settings__more">
        <summary>
          <ChevronRight size={14} className="settings__more-chev" aria-hidden />
          Customize file names
        </summary>
        <div className="settings__more-body">
          <TextField
            label="File path pattern"
            mono
            value={draft.template}
            onChange={(e) => update({ template: e.target.value })}
            hint="Words in curly brackets are filled in for each file. Click a part below to add it."
          />
          <div className="tokens" aria-label="Add a part">
            {[...draft.levels, ...(PART_TOKENS[draft.kind] ?? ["title", "volume", "year"]), "file", "ext"].filter((v, i, a) => a.indexOf(v) === i).map((t) => (
              <button key={t} type="button" className="chip chip--soft" onClick={() => insert(`{${t}}`)}>
                + {partLabel(t)}
              </button>
            ))}
          </div>
          <TextField label="Files Archivist can’t place go to" mono value={draft.fallback} onChange={(e) => update({ fallback: e.target.value })} />
        </div>
      </details>
    </div>
  );
}

/** Folders left as they are: catalogued, but never given a place or moved (such as Maps in a library of rulebooks). */
function KeptFolders({ draft, update }: PaneProps) {
  const [folder, setFolder] = useState("");
  const folders = useFolders();
  const kept = draft.keptFolders ?? [];
  const add = () => {
    const f = folder.trim().replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
    if (!f || kept.some((k) => k.toLowerCase() === f.toLowerCase())) return;
    update({ keptFolders: [...kept, f] });
    setFolder("");
  };
  return (
    <div className="field">
      <span className="field__label">Folders left as they are</span>
      <ul role="list" className="rules">
        {kept.length === 0 && <li className="rules__empty">Every folder is organized.</li>}
        {kept.map((k) => (
          <li key={k} className="rule">
            <code>{showPath(k)}</code>
            <IconButton label={`Organize ${showPath(k)} again`} icon={<X size={14} />} size="sm" onClick={() => update({ keptFolders: kept.filter((x) => x !== k) })} />
          </li>
        ))}
      </ul>
      <form
        className="rules__add"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <TextField aria-label="A folder to leave as it is" mono value={folder} onChange={(e) => setFolder(e.target.value)} placeholder={presetMeta(draft.kind).kept} list="kept-folder-options" wrapClassName="rules__field" />
        <datalist id="kept-folder-options">
          {(folders.data ?? []).map((f) => (
            <option key={f.path} value={f.path} />
          ))}
        </datalist>
        <Button type="submit" icon={<Plus size={15} />} disabled={!folder.trim()}>Leave as it is</Button>
      </form>
      <p className="field__hint">Items in these folders stay where they are: Archivist doesn’t suggest a place for them, and organizing never moves them. They are still found, browsed and tagged.</p>
    </div>
  );
}

function Ignore({ draft, update }: PaneProps) {
  const [rule, setRule] = useState("");
  const lastSkipped = skippedText(useUI((s) => s.lastSkipped));
  const add = () => {
    const r = rule.trim();
    if (!r || draft.ignore.includes(r)) return;
    update({ ignore: [...draft.ignore, r] });
    setRule("");
  };
  return (
    <div className="pane">
      <PaneHead title="Skipped files">
        Archivist leaves files and folders that match these alone. Hidden files and system files are always skipped.
      </PaneHead>
      <ul role="list" className="rules">
        {draft.ignore.length === 0 && <li className="rules__empty">Nothing extra is skipped.</li>}
        {draft.ignore.map((r) => (
          <li key={r} className="rule">
            <code>{r}</code>
            <IconButton label={`Stop skipping ${r}`} icon={<X size={14} />} size="sm" onClick={() => update({ ignore: draft.ignore.filter((x) => x !== r) })} />
          </li>
        ))}
      </ul>
      <form
        className="rules__add"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <TextField aria-label="Something to skip" mono value={rule} onChange={(e) => setRule(e.target.value)} placeholder="**/Work in progress/**" wrapClassName="rules__field" />
        <Button type="submit" icon={<Plus size={15} />} disabled={!rule.trim()}>Skip</Button>
      </form>
      {lastSkipped && <p className="rules__last">After the last scan: {lastSkipped}.</p>}
      <p className="field__hint">
        <code>*</code> stands for any name and <code>**</code> for any number of folders. For example, <code>**/Scans/**</code> skips every folder called Scans.
      </p>
    </div>
  );
}

/** Backups of Archivist's records (D3): listed with dates, each can be restored. Out of the way on purpose. */
function Backups() {
  const backups = useBackups();
  const library = useUI((s) => s.library)!;
  const openSheet = useUI((s) => s.openSheet);
  const busy = useBusy();
  const [restoring, setRestoring] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);

  async function restore(id: string) {
    setConfirm(null);
    setRestoring(id);
    try {
      // The library is closed and opened again: whatever happened, the screen follows (S16).
      const { outcome, error } = await whileSwitching(() => api.backupRestore(id));
      openSheet(null);
      const open = await handleOutcome(library.root, outcome);
      if (error) toast({ tone: "error", title: "Couldn’t restore the backup", description: open ? `${error} Your library is as it was.` : error });
      else if (open) toast({ tone: "success", title: "Backup restored", description: "Checking your files for anything newer…" });
    } catch (e) {
      toast({ tone: "error", title: "Couldn’t restore the backup", description: String(e) });
    } finally {
      setRestoring(null);
    }
  }

  return (
    <div className="pane">
      <PaneHead title="Backups">
        Each time you open this library, Archivist saves a copy of what it knows about it: places, names and your decisions. Your files themselves are not part of it.
      </PaneHead>
      {backups.isLoading ? (
        <Loading />
      ) : backups.isError ? (
        <p className="muted">Couldn’t list the backups: {String(backups.error)}</p>
      ) : !backups.data?.length ? (
        <p className="muted">No backups yet. One is made the next time you open this library.</p>
      ) : (
        <ul role="list" className="rules">
          {backups.data.map((b) => (
            <li key={b.id} className="rule">
              <span title={formatDate(b.createdAt)}>
                {relativeTime(b.createdAt)} <span className="muted">· {formatBytes(b.size)}</span>
              </span>
              {confirm === b.id ? (
                <span className="backup__confirm">
                  <span className="muted">Go back to this copy?</span>
                  <Button size="sm" variant="ghost" onClick={() => setConfirm(null)}>
                    Cancel
                  </Button>
                  <Button size="sm" variant="primary" loading={restoring === b.id} onClick={() => restore(b.id)}>
                    Restore
                  </Button>
                </span>
              ) : (
                <Button size="sm" variant="secondary" disabled={busy || !!restoring} onClick={() => setConfirm(b.id)}>
                  Restore…
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
      <p className="field__hint">Restoring goes back to what Archivist knew at that moment. The current copy is kept aside, not deleted, and Archivist then checks your files for anything newer.</p>
    </div>
  );
}

/** "Check for updates" under the version: says how it went, in a few words. */
function UpdateCheck() {
  const status = useUpdate((s) => s.status);
  const version = useUpdate((s) => s.version);
  const error = useUpdate((s) => s.error);
  const check = useUpdate((s) => s.check);
  const restart = useUpdate((s) => s.restart);
  const line =
    status === "checking"
      ? "Checking…"
      : status === "up-to-date"
        ? "You have the latest version."
        : status === "downloading"
          ? `Downloading ${version ?? "the update"}…`
          : status === "failed"
            ? "Couldn’t check right now. Please try again later."
            : null;
  return (
    <div className="settings__update">
      {status === "ready" ? (
        <button
          type="button"
          className="link"
          onClick={() => restart().catch((e) => toast({ title: "Not right now", description: String(e) }))}
        >
          Restart to update{version ? ` to ${version}` : ""}
        </button>
      ) : (
        <button type="button" className="link" disabled={status === "checking" || status === "downloading"} onClick={() => void check(true)}>
          Check for updates
        </button>
      )}
      {line && (
        <span className="settings__update-status" role="status" title={error ?? undefined}>
          {line}
        </span>
      )}
    </div>
  );
}
