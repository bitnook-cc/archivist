import { BookOpen, Bot, ChevronRight, KeyRound, Plus, ShieldAlert, Terminal, Trash2 } from "lucide-react";
import { useState } from "react";
import { api, type Lookup, type LookupDraft } from "../../api";
import { useLookupChange, useProviders } from "../../api/queries";
import { inSentence, STATUS_LABEL } from "../../lib/lookups";
import { Badge, Button, Dialog, Loading, Segmented, Switch, TextField, toast } from "../../ui";

/** Text excerpt choices of the "Add an AI model" form. */
const EXCERPTS = { off: 0, short: 4000, longer: 12000 } as const;
type Excerpt = keyof typeof EXCERPTS;

const TONE: Record<Lookup["status"], "neutral" | "success" | "warning" | "danger"> = {
  "not-allowed": "neutral",
  allowed: "success",
  changed: "warning",
  problem: "danger",
};

const ICON: Record<Lookup["kind"], typeof Bot> = { llm: Bot, openlibrary: BookOpen, command: Terminal, invalid: ShieldAlert };

const failed = (title: string) => (e: unknown) => toast({ tone: "error", title, description: String(e) });

/**
 * Settings › Look-ups: services Archivist can ask about a file (tag providers, design §7). A look-up
 * defined in the library runs only after it was allowed on this computer (review D1).
 */
export function LookupsPane() {
  const providers = useProviders();
  const [allowing, setAllowing] = useState<string | null>(null);
  const [keyFor, setKeyFor] = useState<string | null>(null);
  const [addingAi, setAddingAi] = useState(false);
  const setAuto = useLookupChange((auto: boolean) => api.providersSetAuto(auto));
  const add = useLookupChange(async (draft: LookupDraft) => {
    const { id, list } = await api.providerAdd(draft);
    setAllowing(id); // a new look-up still needs "Allow on this computer"
    return list;
  });

  const data = providers.data;
  const list = data?.lookups ?? [];
  const busy = !!data?.busy;
  const find = (id: string | null) => list.find((l) => l.id === id) ?? null;
  const hasOpenLibrary = list.some((l) => l.kind === "openlibrary");

  return (
    <div className="pane">
      <header className="pane__head">
        <h2>Look-ups</h2>
        <p>
          Look-ups help Archivist suggest where things belong by asking a book catalog, an AI model or your own script. Nothing is sent anywhere until you allow a look-up on this
          computer.
        </p>
      </header>

      {busy && <p className="lookups__busy">Archivist is busy with your files right now. You can change look-ups as soon as it’s done.</p>}

      {providers.isLoading ? (
        <Loading />
      ) : providers.isError ? (
        <p className="muted">Couldn’t list the look-ups: {String(providers.error)}</p>
      ) : list.length === 0 ? (
        <p className="muted lookups__empty">No look-ups yet. Add one below.</p>
      ) : (
        <ul role="list" className="lookups">
          {list.map((l) => (
            <LookupRow key={l.id} lookup={l} busy={busy} onAllow={() => setAllowing(l.id)} onKey={() => setKeyFor(l.id)} />
          ))}
        </ul>
      )}

      <div className="field">
        <span className="field__label">Add a look-up</span>
        <div className="lookups__add">
          <button type="button" className="lookups__option" disabled={busy} onClick={() => setAddingAi(true)}>
            <Bot size={18} aria-hidden />
            <span>
              <strong>AI model</strong>
              <span className="muted">Works with Ollama, LM Studio, OpenAI and other services that use the OpenAI format.</span>
            </span>
            <Plus size={15} aria-hidden />
          </button>
          <button
            type="button"
            className="lookups__option"
            disabled={busy || hasOpenLibrary || add.isPending}
            onClick={() => add.mutate({ kind: "openlibrary" }, { onError: failed("Couldn’t add Open Library") })}
          >
            <BookOpen size={18} aria-hidden />
            <span>
              <strong>Book details from Open Library</strong>
              <span className="muted">{hasOpenLibrary ? "Already added." : "Author, series and year for books with an ISBN. Free, no account needed."}</span>
            </span>
            {!hasOpenLibrary && <Plus size={15} aria-hidden />}
          </button>
        </div>
      </div>

      <div className="lookups__auto">
        <div>
          <span className="field__label">Ask automatically after each scan</span>
          <p className="field__hint">Only look-ups you allowed on this computer are asked, and only about items that don’t have a place yet.</p>
        </div>
        <Switch
          label="Ask automatically after each scan"
          checked={!!data?.auto}
          onChange={(v) => !busy && setAuto.mutate(v, { onError: failed("Couldn’t change that") })}
        />
      </div>

      <details className="settings__more">
        <summary>
          <ChevronRight size={14} className="settings__more-chev" aria-hidden />
          Advanced
        </summary>
        <div className="settings__more-body">
          <p className="field__hint">
            Your own script can be added by editing <code>.archivist/library.toml</code> in the library folder (the <code>[providers]</code> section). It shows up here and still
            needs “Allow on this computer”.
          </p>
        </div>
      </details>

      <AllowDialog lookup={find(allowing)} onClose={() => setAllowing(null)} />
      <KeyDialog lookup={find(keyFor)} onClose={() => setKeyFor(null)} />
      <AddAiDialog open={addingAi} onClose={() => setAddingAi(false)} onAdded={(id) => setAllowing(id)} />
    </div>
  );
}

function LookupRow({ lookup: l, busy, onAllow, onKey }: { lookup: Lookup; busy: boolean; onAllow: () => void; onKey: () => void }) {
  const revoke = useLookupChange((id: string) => api.providerRevoke(id));
  const clearKey = useLookupChange((l: Lookup) => api.providerClearKey(l.id, l.origin ?? ""));
  const remove = useLookupChange((id: string) => api.providerRemove(id));
  const [confirmRemove, setConfirmRemove] = useState(false);
  const Icon = ICON[l.kind] ?? ShieldAlert;
  return (
    <li className="lookup">
      <span className="lookup__icon" aria-hidden>
        <Icon size={16} />
      </span>
      <div className="lookup__body">
        <div className="lookup__head">
          <strong>{l.name}</strong>
          <Badge tone={TONE[l.status]}>{STATUS_LABEL[l.status]}</Badge>
        </div>
        <p className="lookup__summary">{l.status === "problem" ? `Problem: ${l.problem}` : l.summary}</p>
        {l.usesKey && (
          <p className="lookup__key">
            <KeyRound size={12} aria-hidden /> {l.hasKey ? "Key saved" : l.local ? "No key (usually not needed on this computer)" : "No key saved"}
          </p>
        )}
        <div className="lookup__actions">
          {(l.status === "not-allowed" || l.status === "changed") && (
            <Button size="sm" variant="primary" disabled={busy} onClick={onAllow}>
              {l.status === "changed" ? "Check and allow again…" : "Allow on this computer…"}
            </Button>
          )}
          {l.status === "allowed" && (
            <Button size="sm" variant="secondary" disabled={busy} loading={revoke.isPending} onClick={() => revoke.mutate(l.id, { onError: failed("Couldn’t change that") })}>
              Stop allowing
            </Button>
          )}
          {l.usesKey && l.status !== "problem" && (
            <Button size="sm" variant="ghost" disabled={busy} onClick={onKey}>
              {l.hasKey ? "Replace key…" : "Set key…"}
            </Button>
          )}
          {l.usesKey && l.hasKey && (
            <Button size="sm" variant="ghost" disabled={busy} loading={clearKey.isPending} onClick={() => clearKey.mutate(l, { onError: failed("Couldn’t remove the key") })}>
              Remove key
            </Button>
          )}
          <div className="spacer" />
          {confirmRemove ? (
            <span className="backup__confirm">
              <span className="muted">Remove from this library?</span>
              <Button size="sm" variant="ghost" onClick={() => setConfirmRemove(false)}>
                Cancel
              </Button>
              <Button
                size="sm"
                variant="danger"
                loading={remove.isPending}
                onClick={() => remove.mutate(l.id, { onError: failed("Couldn’t remove the look-up"), onSettled: () => setConfirmRemove(false) })}
              >
                Remove
              </Button>
            </span>
          ) : (
            <Button size="sm" variant="ghost" icon={<Trash2 size={13} />} disabled={busy} onClick={() => setConfirmRemove(true)} aria-label={`Remove ${l.name}`}>
              Remove
            </Button>
          )}
        </div>
      </div>
    </li>
  );
}

/** Shows exactly what runs and where data goes before allowing; the hash shown goes back with the answer. */
function AllowDialog({ lookup, onClose }: { lookup: Lookup | null; onClose: () => void }) {
  const providers = useProviders();
  const allow = useLookupChange(({ id, hash }: { id: string; hash: string }) => api.providerAllow(id, hash));
  const l = lookup;
  function onAllow() {
    if (!l) return;
    allow.mutate(
      { id: l.id, hash: l.configHash },
      {
        onSuccess: () => {
          toast({ tone: "success", title: `${l.name} is allowed on this computer` });
          onClose();
        },
        onError: (e) => {
          failed("Not allowed")(e);
          void providers.refetch();
          onClose();
        },
      },
    );
  }
  return (
    <Dialog
      open={!!l}
      onOpenChange={(o) => !o && onClose()}
      title={l ? `Allow ${inSentence(l.name)} on this computer?` : ""}
      size="md"
      footer={
        <>
          <div className="spacer" />
          <Button variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" loading={allow.isPending} onClick={onAllow} disabled={!l || l.status === "problem"} data-autofocus>
            Allow
          </Button>
        </>
      }
    >
      {l && (
        <div className="allow">
          {l.kind === "command" ? (
            <>
              <div className="field">
                <span className="field__label">What runs</span>
                <p className="allow__box mono" data-selectable>
                  {l.runs}
                </p>
                <p className="field__hint">In this library’s folder, once for each file you ask about.</p>
              </div>
              <div className="notice notice--warning" role="note">
                <ShieldAlert size={16} className="notice__icon" aria-hidden />
                <div className="notice__body">
                  <p>This runs a program on your computer, with your permissions. Only allow it if you trust whoever set up this library.</p>
                </div>
              </div>
            </>
          ) : (
            <div className="field">
              <span className="field__label">Where your data goes</span>
              <p className="allow__box" data-selectable>
                <strong>{l.origin}</strong>
                {l.local && <span className="muted"> · on this computer</span>}
              </p>
              {l.address && l.address !== l.origin && <p className="field__hint mono">{l.address}</p>}
            </div>
          )}
          <div className="field">
            <span className="field__label">What is sent for each file</span>
            <ul className="allow__sends">
              {l.sends.map((s) => (
                <li key={s}>{s}</li>
              ))}
            </ul>
          </div>
          <p className="field__hint">
            This permission is for this computer only. If the look-up’s settings change, Archivist asks again. Nothing{" "}
            {l.kind === "command" ? "runs" : "is sent"} until you ask, or after a scan if you turned that on.
          </p>
        </div>
      )}
    </Dialog>
  );
}

/** Saves a key in the system keychain for the address shown. An existing key is never displayed. */
function KeyDialog({ lookup, onClose }: { lookup: Lookup | null; onClose: () => void }) {
  const [key, setKey] = useState("");
  const save = useLookupChange(({ l, key }: { l: Lookup; key: string }) => api.providerSetKey(l.id, l.origin ?? "", key));
  const close = () => {
    setKey("");
    onClose();
  };
  const l = lookup;
  return (
    <Dialog
      open={!!l}
      onOpenChange={(o) => !o && close()}
      title={l ? `Key for ${inSentence(l.name)}` : ""}
      size="sm"
      footer={
        <>
          <div className="spacer" />
          <Button variant="secondary" onClick={close}>
            Cancel
          </Button>
          <Button
            variant="primary"
            disabled={!key.trim()}
            loading={save.isPending}
            onClick={() =>
              l &&
              save.mutate(
                { l, key },
                {
                  onSuccess: () => {
                    toast({ tone: "success", title: "Key saved" });
                    close();
                  },
                  onError: failed("Couldn’t save the key"),
                },
              )
            }
          >
            Save key
          </Button>
        </>
      }
    >
      {l && (
        <form
          className="allow"
          onSubmit={(e) => {
            e.preventDefault();
            if (key.trim()) save.mutate({ l, key }, { onSuccess: () => (toast({ tone: "success", title: "Key saved" }), close()), onError: failed("Couldn’t save the key") });
          }}
        >
          <p>
            The key is kept in this computer’s keychain and only ever sent to <strong>{l.origin}</strong>.
          </p>
          <TextField
            label="Key"
            type="password"
            autoComplete="off"
            value={key}
            onChange={(e) => setKey(e.target.value)}
            placeholder={l.hasKey ? "A key is saved. Paste a new one to replace it." : "Paste the key here"}
            data-autofocus
          />
        </form>
      )}
    </Dialog>
  );
}

function AddAiDialog({ open, onClose, onAdded }: { open: boolean; onClose: () => void; onAdded: (id: string) => void }) {
  const [address, setAddress] = useState("http://localhost:11434/v1");
  const [model, setModel] = useState("");
  const [excerpt, setExcerpt] = useState<Excerpt>("off");
  const add = useLookupChange(async (draft: LookupDraft) => {
    const { id, list } = await api.providerAdd(draft);
    onAdded(id);
    return list;
  });
  const submit = () =>
    add.mutate(
      { kind: "llm", address, model, textChars: EXCERPTS[excerpt] },
      {
        onSuccess: () => {
          setModel("");
          onClose();
        },
        onError: failed("Couldn’t add the AI model"),
      },
    );
  const hint =
    excerpt === "off"
      ? "Only file names and details like the title are sent."
      : `Also the first ${EXCERPTS[excerpt].toLocaleString()} characters of text from PDFs and text files.`;
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !o && onClose()}
      title="Add an AI model"
      description="Works with services that use the OpenAI format, such as Ollama, LM Studio or OpenAI itself."
      size="md"
      footer={
        <>
          <div className="spacer" />
          <Button variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" disabled={!address.trim() || !model.trim()} loading={add.isPending} onClick={submit}>
            Add
          </Button>
        </>
      }
    >
      <form
        className="allow"
        onSubmit={(e) => {
          e.preventDefault();
          if (address.trim() && model.trim()) submit();
        }}
      >
        <TextField label="Address" mono value={address} onChange={(e) => setAddress(e.target.value)} hint="Usually ends in /v1. http://localhost:… means a model on this computer." />
        <TextField label="Model" mono value={model} onChange={(e) => setModel(e.target.value)} placeholder="qwen2.5:14b" data-autofocus />
        <div className="field">
          <span className="field__label">Text from the file</span>
          <Segmented
            label="Text from the file"
            value={excerpt}
            onChange={setExcerpt}
            options={[
              { value: "off", label: "Off" },
              { value: "short", label: "Short" },
              { value: "longer", label: "Longer" },
            ]}
          />
          <p className="field__hint">{hint}</p>
        </div>
        <p className="field__hint">After adding it, you’ll see exactly what is sent and can allow it on this computer.</p>
      </form>
    </Dialog>
  );
}
