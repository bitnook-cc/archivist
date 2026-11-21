import { Bot, EyeOff, FolderTree, GripVertical, Plus, Settings2, Terminal, Trash2, X, Puzzle } from "lucide-react";
import { useEffect, useState, type DragEvent, type ReactNode } from "react";
import type { LibrarySettings, ProviderConfig } from "../../api";
import { usePresets, useSaveSettings, useSettings } from "../../api/queries";
import { levelLabel } from "../../lib/format";
import { presetMeta, renderTemplate } from "../../lib/presets";
import { useUI } from "../../state/store";
import { Badge, Button, Dialog, IconButton, Loading, Segmented, Switch, TextField, toast } from "../../ui";
import "./settings.css";

type Section = "general" | "folders" | "providers" | "ignore";
const SECTIONS: { id: Section; label: string; icon: ReactNode }[] = [
  { id: "general", label: "General", icon: <Settings2 size={16} /> },
  { id: "folders", label: "Folder structure", icon: <FolderTree size={16} /> },
  { id: "providers", label: "Tag providers", icon: <Puzzle size={16} /> },
  { id: "ignore", label: "Ignore rules", icon: <EyeOff size={16} /> },
];

export function SettingsSheet() {
  const sheet = useUI((s) => s.sheet);
  const openSheet = useUI((s) => s.openSheet);
  const setLibrary = useUI((s) => s.setLibrary);
  const open = sheet === "settings";
  const settings = useSettings(open);
  const save = useSaveSettings();
  const [draft, setDraft] = useState<LibrarySettings | null>(null);
  const [section, setSection] = useState<Section>("general");

  useEffect(() => {
    if (open && settings.data) setDraft(structuredClone(settings.data));
    if (!open) setDraft(null);
  }, [open, settings.data]);

  const dirty = !!draft && !!settings.data && JSON.stringify(draft) !== JSON.stringify(settings.data);
  const update = (patch: Partial<LibrarySettings>) => setDraft((d) => (d ? { ...d, ...patch } : d));

  function onSave() {
    if (!draft) return;
    save.mutate(draft, {
      onSuccess: (info) => {
        setLibrary(info);
        toast({ tone: "success", title: "Settings saved" });
        openSheet(null);
      },
      onError: (e) => toast({ tone: "error", title: "Couldn't save settings", description: String(e) }),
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
          <p className="muted">Couldn't load settings: {String(settings.error)}</p>
        ) : (
          <Loading />
        )
      ) : (
        <div className="settings">
          <nav className="settings__nav" aria-label="Settings sections">
            {SECTIONS.map((s) => (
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
          </nav>
          <div className="settings__pane">
            {section === "general" && <General draft={draft} update={update} />}
            {section === "folders" && <Folders draft={draft} update={update} />}
            {section === "providers" && <Providers draft={draft} update={update} />}
            {section === "ignore" && <Ignore draft={draft} update={update} />}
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
  const library = useUI((s) => s.library)!;
  const presets = usePresets();
  const meta = presetMeta(draft.kind);
  const Icon = meta.icon;
  const kindLabel = presets.data?.find((p) => p.id === draft.kind)?.label ?? draft.kind;
  return (
    <div className="pane">
      <PaneHead title="General" />
      <TextField label="Library name" value={draft.name} onChange={(e) => update({ name: e.target.value })} error={!draft.name.trim() ? "Give your library a name." : undefined} />
      <div className="field">
        <span className="field__label">Type</span>
        <div className="kv-card">
          <span className="kv-card__icon"><Icon size={16} /></span>
          <div>
            <strong>{kindLabel}</strong>
            <p className="muted">{meta.blurb}</p>
          </div>
        </div>
      </div>
      <div className="field">
        <span className="field__label">Folder</span>
        <p className="mono settings__path" data-selectable>{library.root}</p>
      </div>
      <div className="field">
        <span className="field__label">When organizing</span>
        <Segmented
          label="When organizing"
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
            : "Files never move. The folder structure exists only inside Archivist."}
        </p>
      </div>
    </div>
  );
}

function Folders({ draft, update }: PaneProps) {
  const [newLevel, setNewLevel] = useState("");
  const [dragIdx, setDragIdx] = useState<number | null>(null);
  const meta = presetMeta(draft.kind);
  const sample: Record<string, string> = { ...meta.sample };
  for (const l of draft.levels) if (!sample[l]) sample[l] = `My ${levelLabel(l)}`;
  const preview = renderTemplate(draft.template, sample);

  const move = (from: number, to: number) => {
    if (to < 0 || to >= draft.levels.length || from === to) return;
    const levels = [...draft.levels];
    const [x] = levels.splice(from, 1);
    levels.splice(to, 0, x);
    update({ levels });
  };
  const addLevel = () => {
    const id = newLevel.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    if (!id || draft.levels.includes(id)) return;
    update({ levels: [...draft.levels, id] });
    setNewLevel("");
  };
  const insert = (token: string) => update({ template: draft.template + token });

  return (
    <div className="pane">
      <PaneHead title="Folder structure">Choose the levels your library is sorted by, from the outermost folder inwards.</PaneHead>

      <div className="field">
        <span className="field__label">Levels</span>
        <ol className="levels" aria-label="Levels, drag to reorder">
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
              <span className="level__n">{i + 1}</span>
              <GripVertical size={14} className="level__grip" aria-hidden />
              <button
                type="button"
                className="level__name"
                aria-label={`${levelLabel(l)}, level ${i + 1}. Use Alt + arrow keys to reorder.`}
                onKeyDown={(e) => {
                  if (!e.altKey) return;
                  if (e.key === "ArrowLeft" || e.key === "ArrowUp") { e.preventDefault(); move(i, i - 1); }
                  if (e.key === "ArrowRight" || e.key === "ArrowDown") { e.preventDefault(); move(i, i + 1); }
                }}
                onClick={() => insert(`{${l}}`)}
                title="Click to add to the name template"
              >
                {levelLabel(l)}
              </button>
              <button
                type="button"
                className="level__remove"
                aria-label={`Remove ${levelLabel(l)}`}
                onClick={() => update({ levels: draft.levels.filter((x) => x !== l) })}
                disabled={draft.levels.length <= 1}
              >
                <X size={12} />
              </button>
            </li>
          ))}
          <li className="level-add">
            <input
              aria-label="New level name"
              placeholder="Add level…"
              value={newLevel}
              onChange={(e) => setNewLevel(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), addLevel())}
            />
            <IconButton label="Add level" icon={<Plus size={14} />} size="sm" onClick={addLevel} disabled={!newLevel.trim()} />
          </li>
        </ol>
        <p className="field__hint">Drag to reorder (or focus a level and press Alt + arrow keys).</p>
      </div>

      <TextField
        label="File path template"
        mono
        value={draft.template}
        onChange={(e) => update({ template: e.target.value })}
        hint={
          <>
            Use <code>{"{level}"}</code> for names, <code>{"{volume:02}"}</code> to pad numbers, <code>{"{series?}"}</code> for optional parts.
          </>
        }
      />
      <div className="tokens" aria-label="Insert a field">
        {[...draft.levels, "title", "volume", "year", "file", "ext"].filter((v, i, a) => a.indexOf(v) === i).map((t) => (
          <button key={t} type="button" className="chip chip--soft" onClick={() => insert(`{${t}}`)}>
            + {t}
          </button>
        ))}
      </div>
      <div className="tpl-preview" aria-live="polite">
        <span className="tpl-preview__label">Example</span>
        <code className="tpl-preview__path">{preview.path || "—"}</code>
        {preview.missing.length > 0 && (
          <p className="tpl-preview__warn">
            Unknown field{preview.missing.length > 1 ? "s" : ""}: {preview.missing.join(", ")}
          </p>
        )}
      </div>

      <TextField label="Items without enough information go to" mono value={draft.fallback} onChange={(e) => update({ fallback: e.target.value })} />
    </div>
  );
}

const KIND_META: Record<string, { label: string; icon: ReactNode; tone: "neutral" | "primary" | "accent" }> = {
  builtin: { label: "Built-in", icon: <Puzzle size={16} />, tone: "neutral" },
  llm: { label: "AI model", icon: <Bot size={16} />, tone: "primary" },
  command: { label: "Script", icon: <Terminal size={16} />, tone: "accent" },
};

function Providers({ draft, update }: PaneProps) {
  const [adding, setAdding] = useState(false);
  const set = (id: string, patch: Partial<ProviderConfig>) =>
    update({ providers: draft.providers.map((p) => (p.id === id ? { ...p, ...patch } : p)) });

  return (
    <div className="pane">
      <PaneHead title="Tag providers">
        Optional helpers that look up extra details online or with an AI model. They are off unless you turn them on, and only receive what’s listed.
      </PaneHead>
      <ul role="list" className="providers">
        {draft.providers.map((p) => {
          const k = KIND_META[p.kind];
          return (
            <li key={p.id} className="provider card">
              <span className="provider__icon">{k.icon}</span>
              <div className="provider__main">
                <div className="provider__title">
                  <strong>{p.label}</strong>
                  <Badge tone={k.tone}>{k.label}</Badge>
                </div>
                {p.sends && <p className="provider__sends">Receives: {p.sends}</p>}
                {(p.endpoint || p.command) && (
                  <p className="provider__detail mono">
                    {p.endpoint ? `${p.endpoint}${p.model ? ` · ${p.model}` : ""}` : p.command?.join(" ")}
                  </p>
                )}
              </div>
              {p.kind !== "builtin" && (
                <IconButton label={`Remove ${p.label}`} icon={<Trash2 size={15} />} size="sm" onClick={() => update({ providers: draft.providers.filter((x) => x.id !== p.id) })} />
              )}
              <Switch label={`Use ${p.label}`} checked={p.enabled} onChange={(v) => set(p.id, { enabled: v })} />
            </li>
          );
        })}
      </ul>
      {adding ? (
        <AddProvider
          onCancel={() => setAdding(false)}
          onAdd={(p) => {
            update({ providers: [...draft.providers, p] });
            setAdding(false);
          }}
        />
      ) : (
        <div>
          <Button icon={<Plus size={15} />} onClick={() => setAdding(true)}>Add provider…</Button>
        </div>
      )}
    </div>
  );
}

function AddProvider({ onAdd, onCancel }: { onAdd: (p: ProviderConfig) => void; onCancel: () => void }) {
  const [kind, setKind] = useState<"llm" | "command">("llm");
  const [label, setLabel] = useState("");
  const [endpoint, setEndpoint] = useState("http://localhost:11434/v1");
  const [model, setModel] = useState("");
  const [command, setCommand] = useState("");
  const valid = label.trim() && (kind === "llm" ? endpoint.trim() && model.trim() : command.trim());
  return (
    <form
      className="add-provider card"
      onSubmit={(e) => {
        e.preventDefault();
        if (!valid) return;
        const id = `${kind}-${label.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
        onAdd(
          kind === "llm"
            ? { id, kind, label: label.trim(), enabled: true, endpoint: endpoint.trim(), model: model.trim(), sends: "File name and the first 4,000 characters of text" }
            : { id, kind, label: label.trim(), enabled: true, command: command.trim().split(/\s+/), sends: "File path and what Archivist already knows about it" },
        );
      }}
    >
      <Segmented
        label="Provider type"
        value={kind}
        onChange={setKind}
        options={[
          { value: "llm", label: "AI model", icon: <Bot size={14} /> },
          { value: "command", label: "Script", icon: <Terminal size={14} /> },
        ]}
      />
      <p className="field__hint">
        {kind === "llm"
          ? "Any OpenAI-compatible service, like Ollama or LM Studio on this computer, or a hosted API."
          : "A program that reads a request on standard input and prints tags as JSON."}
      </p>
      <TextField label="Name" autoFocus value={label} onChange={(e) => setLabel(e.target.value)} placeholder={kind === "llm" ? "Local AI" : "My tagger"} />
      {kind === "llm" ? (
        <div className="add-provider__row">
          <TextField label="Address" mono value={endpoint} onChange={(e) => setEndpoint(e.target.value)} />
          <TextField label="Model" mono value={model} onChange={(e) => setModel(e.target.value)} placeholder="qwen2.5:14b" />
        </div>
      ) : (
        <TextField label="Command" mono value={command} onChange={(e) => setCommand(e.target.value)} placeholder="python tools/tag.py" />
      )}
      <div className="add-provider__actions">
        <Button variant="ghost" onClick={onCancel}>Cancel</Button>
        <Button type="submit" variant="primary" disabled={!valid}>Add</Button>
      </div>
    </form>
  );
}

function Ignore({ draft, update }: PaneProps) {
  const [rule, setRule] = useState("");
  const add = () => {
    const r = rule.trim();
    if (!r || draft.ignore.includes(r)) return;
    update({ ignore: [...draft.ignore, r] });
    setRule("");
  };
  return (
    <div className="pane">
      <PaneHead title="Ignore rules">
        Files and folders matching these patterns are skipped when scanning. Hidden files and system junk are always ignored.
      </PaneHead>
      <ul role="list" className="rules">
        {draft.ignore.length === 0 && <li className="rules__empty">No custom rules.</li>}
        {draft.ignore.map((r) => (
          <li key={r} className="rule">
            <code>{r}</code>
            <IconButton label={`Remove rule ${r}`} icon={<X size={14} />} size="sm" onClick={() => update({ ignore: draft.ignore.filter((x) => x !== r) })} />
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
        <TextField aria-label="New ignore rule" mono value={rule} onChange={(e) => setRule(e.target.value)} placeholder="**/Work in progress/**" wrapClassName="rules__field" />
        <Button type="submit" icon={<Plus size={15} />} disabled={!rule.trim()}>Add rule</Button>
      </form>
      <p className="field__hint">
        <code>*</code> matches any name, <code>**</code> matches any number of folders.
      </p>
    </div>
  );
}
