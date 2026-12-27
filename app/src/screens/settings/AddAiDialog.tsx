import { ExternalLink } from "lucide-react";
import { useState } from "react";
import { api, type AiModel, type AiService, type Lookup, type ServicePage } from "../../api";
import { useLookupChange } from "../../api/queries";
import { Button, Dialog, Segmented, Select, TextField, toast } from "../../ui";

/** How much text of a file goes along. */
const EXCERPTS = { off: 0, short: 4000, longer: 12000 } as const;
type Excerpt = keyof typeof EXCERPTS;

interface Preset {
  id: AiService;
  name: string;
  /** Like `Service::endpoint` in the core. */
  address: string;
  /** Where to get a key; none for programs on this computer. */
  page?: ServicePage;
}

const PRESETS: Preset[] = [
  { id: "openai", name: "OpenAI", address: "https://api.openai.com/v1", page: "openai-keys" },
  { id: "claude", name: "Claude", address: "https://api.anthropic.com/v1", page: "claude-keys" },
  { id: "gemini", name: "Gemini", address: "https://generativelanguage.googleapis.com/v1beta/openai", page: "gemini-keys" },
  { id: "openrouter", name: "OpenRouter", address: "https://openrouter.ai/api/v1", page: "openrouter-keys" },
  { id: "ollama", name: "Ollama (on this computer)", address: "http://localhost:11434/v1" },
  { id: "lmstudio", name: "LM Studio (on this computer)", address: "http://localhost:1234/v1" },
];
const OTHER = "other";
/** The model list's last entry: type a name instead. */
const TYPED = "\0typed";

/** `Error: x` as `x`. */
const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * "Add an AI model": pick a service, paste its key, choose one of its models. "Another service" asks
 * for the address and the model's name instead. Allowing it on this computer comes afterwards.
 */
export function AddAiDialog({ open, ...rest }: { open: boolean; lookups: Lookup[]; onClose: () => void; onAdded: (id: string) => void }) {
  // Mounted while open: a typed key never outlives the dialog.
  return open ? <AddAiForm {...rest} /> : null;
}

function AddAiForm({ lookups, onClose, onAdded }: { lookups: Lookup[]; onClose: () => void; onAdded: (id: string) => void }) {
  const [service, setService] = useState<AiService | typeof OTHER>("openai");
  const [address, setAddress] = useState("");
  const [key, setKey] = useState("");
  const [models, setModels] = useState<AiModel[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [picked, setPicked] = useState("");
  const [typed, setTyped] = useState("");
  const [excerpt, setExcerpt] = useState<Excerpt>("off");

  const preset = PRESETS.find((p) => p.id === service) ?? null;
  const cloud = !!preset?.page;
  const keySaved = !!preset && lookups.some((l) => l.keyFor === preset.address && l.hasCredential);
  const canList = !!preset && (!cloud || !!key.trim() || keySaved);
  const typing = !preset || picked === TYPED;
  const model = typing ? typed.trim() : picked;
  const target = preset ? preset.address : address.trim();
  const ready = !!target && !!model && (!cloud || !!key.trim() || keySaved);

  /** The list belongs to one service and key. */
  const forgetModels = () => {
    setModels(null);
    setPicked("");
    setProblem(null);
  };
  const choose = (next: string) => {
    setService(next as typeof service);
    setKey("");
    setTyped("");
    forgetModels();
  };
  const list = async () => {
    if (!preset || !canList || loading) return;
    setLoading(true);
    setProblem(null);
    try {
      const found = await api.providerModels(preset.id, key.trim());
      setModels(found);
      setPicked(found.length ? "" : TYPED);
      if (!found.length) setProblem(cloud ? "This service listed no models for your key. You can type a name." : "No models are installed there yet. You can type a name.");
    } catch (e) {
      setProblem(message(e));
    } finally {
      setLoading(false);
    }
  };

  const add = useLookupChange(async () => {
    const { id, list: added } = await api.providerAdd({ kind: "llm", address: target, model, textChars: EXCERPTS[excerpt] });
    let now = added;
    const keyFor = added.lookups.find((l) => l.id === id)?.keyFor;
    if (key.trim() && keyFor) {
      // The model is added either way; its row offers the key again.
      try {
        now = await api.providerSetKey(id, keyFor, key.trim());
      } catch (e) {
        toast({ tone: "error", title: "The model was added, but not its key", description: message(e) });
      }
    }
    onAdded(id);
    return now;
  });
  const submit = () => add.mutate(undefined, { onSuccess: onClose, onError: (e) => setProblem(message(e)) });

  return (
    <Dialog
      open
      onOpenChange={(o) => !o && onClose()}
      title="Add an AI model"
      description="Archivist asks it about files that nothing else could identify."
      size="md"
      footer={
        <>
          <div className="spacer" />
          <Button variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" disabled={!ready} loading={add.isPending} onClick={submit}>
            Add
          </Button>
        </>
      }
    >
      <form
        className="allow"
        onSubmit={(e) => {
          e.preventDefault();
          if (ready) submit();
          else if (!models) void list();
        }}
      >
        <Select
          label="Service"
          value={service}
          disabled={loading}
          onChange={(e) => choose(e.target.value)}
          options={[...PRESETS.map((p) => ({ value: p.id as string, label: p.name })), { value: OTHER, label: "Another service…" }]}
          data-autofocus
        />
        {!preset && (
          <TextField
            label="Address"
            mono
            value={address}
            onChange={(e) => setAddress(e.target.value)}
            placeholder="https://…/v1"
            hint="Any service that uses the OpenAI format. The address usually ends in /v1."
          />
        )}
        {(cloud || !preset) && (
          <div className="field">
            <TextField
              label={preset ? "API key" : "API key (if it needs one)"}
              type="password"
              autoComplete="off"
              value={key}
              disabled={loading}
              onChange={(e) => {
                setKey(e.target.value);
                forgetModels();
              }}
              placeholder={keySaved ? "A key is saved. Leave empty to use it." : "Paste it here"}
              hint="Saved in your computer’s keychain, and only ever sent to this service."
            />
            {preset?.page && (
              <button
                type="button"
                className="lookup-link"
                onClick={() => api.openServicePage(preset.page!).catch((e) => toast({ tone: "error", title: "Couldn’t open the page", description: message(e) }))}
              >
                Get an API key
                <ExternalLink size={12} aria-hidden />
              </button>
            )}
          </div>
        )}
        {preset &&
          (models ? (
            <Select
              label="Model"
              value={picked}
              onChange={(e) => setPicked(e.target.value)}
              options={[
                { value: "", label: "Choose a model…" },
                ...models.map((m) => ({ value: m.id, label: m.name ? `${m.name} (${m.id})` : m.id })),
                { value: TYPED, label: "Type a name…" },
              ]}
              hint={cloud ? "Smaller models cost less and are usually good enough for this." : undefined}
            />
          ) : (
            <div className="field">
              <span className="field__label">Model</span>
              <div>
                <Button variant="secondary" disabled={!canList} loading={loading} onClick={() => void list()}>
                  Show models
                </Button>
              </div>
              {!canList && <p className="field__hint">Paste your key first.</p>}
            </div>
          ))}
        {typing && <TextField label={preset ? "Name of the model" : "Model"} mono value={typed} onChange={(e) => setTyped(e.target.value)} placeholder="As the service writes it" />}
        {problem && (
          <p className="field__error" role="alert">
            {problem}
          </p>
        )}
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
          <p className="field__hint">
            {excerpt === "off" ? "Only file names and details like the title are sent." : `Also the first ${EXCERPTS[excerpt].toLocaleString()} characters of text from PDFs and text files.`}
          </p>
        </div>
        <p className="field__hint">
          {cloud && "The service charges your account for each file it is asked about. "}
          After adding it, you’ll see exactly what is sent and can allow it on this computer.
        </p>
        {/* Enter lists the models, then adds the chosen one. */}
        <button type="submit" className="sr-only" tabIndex={-1} aria-hidden />
      </form>
    </Dialog>
  );
}
