import { BookOpen, Bot, ChevronRight, Clapperboard, ExternalLink, KeyRound, Library, Plus, ShieldAlert, Tags, Terminal, Trash2 } from "lucide-react";
import { useEffect, useState } from "react";
import { api, type Lookup, type LookupDraft, type ServicePage } from "../../api";
import { useLookupChange, useProviders, useTagSources, useTagsRemoveSource } from "../../api/queries";
import { isVideoLibrary } from "../../lib/format";
import { inSentence, nextStep } from "../../lib/lookups";
import { useUI } from "../../state/store";
import { Badge, Button, Dialog, Loading, Segmented, Switch, TextField, toast } from "../../ui";

/** Text excerpt choices of the "Add an AI model" form. */
const EXCERPTS = { off: 0, short: 4000, longer: 12000 } as const;
type Excerpt = keyof typeof EXCERPTS;

const ICON: Record<Lookup["kind"], typeof Bot> = {
  llm: Bot,
  openlibrary: BookOpen,
  metron: Library,
  comicvine: Library,
  tmdb: Clapperboard,
  command: Terminal,
  invalid: ShieldAlert,
};

/** The services with an account: where their login or key belongs, and where to get one. */
const SERVICES = {
  metron: { origin: "https://metron.cloud", page: "metron-signup", link: "Create a free Metron account" },
  comicvine: { origin: "https://comicvine.gamespot.com", page: "comicvine-api", link: "Get a free API key" },
  tmdb: { origin: "https://api.themoviedb.org", page: "tmdb-api", link: "Get a free API key" },
} as const satisfies Record<string, { origin: string; page: ServicePage; link: string }>;
type Service = keyof typeof SERVICES;
const isService = (kind: string): kind is Service => kind in SERVICES;
const host = (origin: string | null) => (origin ?? "").replace(/^https?:\/\//, "");

const failed = (title: string) => (e: unknown) => toast({ tone: "error", title, description: String(e) });

/** TMDB asks every app that uses it to say this. */
const TMDB_NOTICE = "This product uses the TMDB API but is not endorsed or certified by TMDB.";

/** The built-in look-ups a comics or video library can add ("Comic details from Metron"). */
const COMIC_OPTIONS: { kind: Service; title: string; text: string }[] = [
  { kind: "metron", title: "Comic details from Metron", text: "Series, publisher and issue details from the community comic database. Needs a free Metron account." },
  { kind: "comicvine", title: "Comic details from ComicVine", text: "Series, publisher and issue details from ComicVine. Needs a free API key." },
];
const VIDEO_OPTIONS: typeof COMIC_OPTIONS = [
  { kind: "tmdb", title: "Movie and TV details from TMDB", text: "Years, genres, cast, episode titles and posters. Needs a free API key." },
];

/**
 * Settings › Look-ups: services Archivist can ask about a file (tag providers, design §7). A look-up
 * defined in the library runs only after it was allowed on this computer (review D1); Metron,
 * ComicVine and TMDB also need the user's login or API key first. Each row offers just the next step.
 */
export function LookupsPane() {
  const providers = useProviders();
  const libraryKind = useUI((s) => s.library?.kind);
  const wantedLookup = useUI((s) => s.settingsLookup);
  const [allowing, setAllowing] = useState<string | null>(null);
  const [keyFor, setKeyFor] = useState<string | null>(null);
  const [addingAi, setAddingAi] = useState(false);
  const setAuto = useLookupChange((auto: boolean) => api.providersSetAuto(auto));
  const add = useLookupChange(async (draft: LookupDraft) => {
    const { id, list } = await api.providerAdd(draft);
    // A new look-up still needs its login or key (comics), then "Allow on this computer".
    const added = list.lookups.find((l) => l.id === id);
    if (added && nextStep(added).kind === "credential") setKeyFor(id);
    else setAllowing(id);
    return list;
  });

  const data = providers.data;
  const list = data?.lookups ?? [];
  const busy = !!data?.busy;
  const find = (id: string | null) => list.find((l) => l.id === id) ?? null;
  const has = (kind: Lookup["kind"]) => list.some((l) => l.kind === kind);
  const comics = libraryKind === "comics";

  // Opened from "Metron was skipped": ask for that look-up's login or key right away.
  useEffect(() => {
    if (!wantedLookup || !data) return;
    useUI.setState({ settingsLookup: null });
    if (data.lookups.some((l) => l.id === wantedLookup)) setKeyFor(wantedLookup);
  }, [wantedLookup, data]);

  /** After a login or key is saved: allowing is the next step, if it isn't allowed yet. */
  const onCredentialSaved = (now: Lookup) => {
    if (now.status === "not-allowed" || now.status === "changed") setAllowing(now.id);
  };

  const videos = isVideoLibrary(libraryKind);
  const serviceButtons = (comics ? COMIC_OPTIONS : videos ? VIDEO_OPTIONS : []).map((o) => {
    const added = has(o.kind);
    return (
      <button
        key={o.kind}
        type="button"
        className="lookups__option"
        disabled={busy || added || add.isPending}
        onClick={() => add.mutate({ kind: o.kind }, { onError: failed(`Couldn’t add ${o.title.replace(/^.* from /, "")}`) })}
      >
        {videos ? <Clapperboard size={18} aria-hidden /> : <Library size={18} aria-hidden />}
        <span>
          <strong>{o.title}</strong>
          <span className="muted">{added ? "Already added." : o.text}</span>
        </span>
        {!added && <Plus size={15} aria-hidden />}
      </button>
    );
  });

  return (
    <div className="pane">
      <header className="pane__head">
        <h2>Look-ups</h2>
        <p>
          Look-ups help Archivist suggest where things belong by asking {comics ? "a comic database" : videos ? "a movie database" : "a book catalog"}, an AI model or your own script. Nothing is sent anywhere
          until you allow a look-up on this computer.
        </p>
      </header>

      {busy && <p className="lookups__busy">Archivist is asking a look-up right now. You can change look-ups as soon as it’s done.</p>}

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
          {serviceButtons}
          <button type="button" className="lookups__option" disabled={busy} onClick={() => setAddingAi(true)}>
            <Bot size={18} aria-hidden />
            <span>
              <strong>AI model</strong>
              <span className="muted">Works with Ollama, LM Studio, OpenAI and other services that use the OpenAI format.</span>
            </span>
            <Plus size={15} aria-hidden />
          </button>
          {!videos && <button
            type="button"
            className="lookups__option"
            disabled={busy || has("openlibrary") || add.isPending}
            onClick={() => add.mutate({ kind: "openlibrary" }, { onError: failed("Couldn’t add Open Library") })}
          >
            <BookOpen size={18} aria-hidden />
            <span>
              <strong>Book details from Open Library</strong>
              <span className="muted">{has("openlibrary") ? "Already added." : "Author, series and year for books with an ISBN. Free, no account needed."}</span>
            </span>
            {!has("openlibrary") && <Plus size={15} aria-hidden />}
          </button>}
        </div>
        {(videos || has("tmdb")) && <p className="field__hint">{TMDB_NOTICE}</p>}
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
      <CredentialDialog lookup={find(keyFor)} onClose={() => setKeyFor(null)} onSaved={onCredentialSaved} />
      <AddAiDialog open={addingAi} onClose={() => setAddingAi(false)} onAdded={(id) => setAllowing(id)} />
    </div>
  );
}

/** What is saved in the keychain for a look-up, in words ("Signed in as martin"). */
function credentialLine(l: Lookup): string | null {
  if (l.credential === "none") return null;
  if (l.credential === "login") return l.hasCredential ? (l.account ? `Signed in as ${l.account}` : "API token saved") : null;
  if (l.hasCredential) return "API key saved";
  if (l.credentialRequired) return null; // the status already says it's needed
  return l.local ? "No key (usually not needed on this computer)" : "No key saved";
}

function LookupRow({ lookup: l, busy, onAllow, onKey }: { lookup: Lookup; busy: boolean; onAllow: () => void; onKey: () => void }) {
  const revoke = useLookupChange((id: string) => api.providerRevoke(id));
  const clearKey = useLookupChange((l: Lookup) => api.providerClearKey(l.id, l.keyFor ?? ""));
  const remove = useLookupChange((id: string) => api.providerRemove(id));
  const [confirmRemove, setConfirmRemove] = useState(false);
  const Icon = ICON[l.kind] ?? ShieldAlert;
  const step = nextStep(l);
  const saved = credentialLine(l);
  const noun = l.credential === "login" ? (l.account ? "login" : "token") : "key";
  return (
    <li className="lookup" id={`lookup-${l.id}`}>
      <span className="lookup__icon" aria-hidden>
        <Icon size={16} />
      </span>
      <div className="lookup__body">
        <div className="lookup__head">
          <strong>{l.title}</strong>
          <Badge tone={step.tone}>{step.label}</Badge>
        </div>
        <p className="lookup__summary">{l.status === "problem" ? `Problem: ${l.problem}` : l.summary}</p>
        {saved && (
          <p className="lookup__key">
            <KeyRound size={12} aria-hidden /> {saved}
          </p>
        )}
        <div className="lookup__actions">
          {step.kind === "credential" && (
            <Button size="sm" variant="primary" disabled={busy} onClick={onKey}>
              {step.action}
            </Button>
          )}
          {(step.kind === "allow" || step.kind === "allow-again") && (
            <Button size="sm" variant="primary" disabled={busy} onClick={onAllow}>
              {step.action}
            </Button>
          )}
          {l.credential !== "none" && l.hasCredential && l.status !== "problem" && (
            <>
              <Button size="sm" variant="ghost" disabled={busy} onClick={onKey}>
                Change…
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled={busy}
                loading={clearKey.isPending}
                onClick={() => clearKey.mutate(l, { onError: failed(`Couldn’t remove the ${noun}`) })}
                aria-label={`Remove the saved ${noun} for ${inSentence(l.name)}`}
              >
                Remove {noun}
              </Button>
            </>
          )}
          {l.credential === "api-key" && !l.credentialRequired && !l.hasCredential && l.status !== "problem" && (
            <Button size="sm" variant="ghost" disabled={busy} onClick={onKey}>
              Set key…
            </Button>
          )}
          {l.status === "allowed" && (
            <Button size="sm" variant="ghost" disabled={busy} loading={revoke.isPending} onClick={() => revoke.mutate(l.id, { onError: failed("Couldn’t change that") })}>
              Stop allowing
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
        <LookupTags lookup={l} busy={busy} />
      </div>
    </li>
  );
}

/** "120 tags from ComicVine are on your items · Remove all…": look-up tags can be taken back in one go. */
function LookupTags({ lookup: l, busy }: { lookup: Lookup; busy: boolean }) {
  const sources = useTagSources();
  const remove = useTagsRemoveSource();
  const [confirm, setConfirm] = useState(false);
  const source = `provider:${l.id}`;
  const n = sources.data?.[source] ?? 0;
  if (!n) return null;
  const tags = `${n.toLocaleString()} ${n === 1 ? "tag" : "tags"}`;
  return (
    <div className="lookup__tags">
      <Tags size={12} aria-hidden />
      {confirm ? (
        <>
          <span>Remove all {tags} from {inSentence(l.name)} in this library? Asking again won’t bring them back.</span>
          <span className="lookup__tags-actions">
            <Button size="sm" variant="ghost" onClick={() => setConfirm(false)}>
              Cancel
            </Button>
            <Button
              size="sm"
              variant="danger"
              loading={remove.isPending}
              onClick={() =>
                remove.mutate(source, {
                  onSuccess: (count) => toast({ tone: "success", title: `Removed ${count.toLocaleString()} ${count === 1 ? "tag" : "tags"} from ${inSentence(l.name)}` }),
                  onError: failed("Couldn’t remove those tags"),
                  onSettled: () => setConfirm(false),
                })
              }
            >
              Remove all
            </Button>
          </span>
        </>
      ) : (
        <>
          <span>
            {tags} from {inSentence(l.name)} on your items.
          </span>
          <button type="button" className="link" disabled={busy} onClick={() => setConfirm(true)}>
            Remove all tags from {inSentence(l.name)}…
          </button>
        </>
      )}
    </div>
  );
}

/**
 * Shows exactly what runs and where data goes before allowing; the hash shown goes back with the
 * answer. The app then asks once more in a system dialog it writes itself (a page can't answer that
 * one), and only a "yes" there allows the look-up (review P4).
 */
function AllowDialog({ lookup, onClose }: { lookup: Lookup | null; onClose: () => void }) {
  const providers = useProviders();
  const allow = useLookupChange(({ id, hash }: { id: string; hash: string }) => api.providerAllow(id, hash));
  const l = lookup;
  function onAllow() {
    if (!l) return;
    allow.mutate(
      { id: l.id, hash: l.configHash },
      {
        onSuccess: (list) => {
          // "Cancel" in the system dialog leaves it as it was: keep this dialog open.
          if (list.lookups.find((x) => x.id === l.id)?.status !== "allowed") return;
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
            Allow…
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
                <p className="field__hint">In a temporary folder of its own, once for each file you ask about.</p>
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
                <strong>{l.keyFor ?? l.address ?? l.origin}</strong>
                {l.local && <span className="muted"> · on this computer</span>}
                {!l.local && (l.keyFor ?? l.address ?? "").startsWith("http://") && <span className="muted"> · not encrypted</span>}
              </p>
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
            This permission is for this computer and this library folder only. If the look-up’s settings change, Archivist asks again. Nothing{" "}
            {l.kind === "command" ? "runs" : "is sent"} until you ask, or after a scan if you turned that on.
          </p>
          <p className="field__hint">After “Allow…”, your computer asks you once more to confirm.</p>
        </div>
      )}
    </Dialog>
  );
}

/** Opens a service's sign-up page in the system browser. */
function ServiceLink({ service }: { service: Service }) {
  const s = SERVICES[service];
  return (
    <button
      type="button"
      className="lookup-link"
      onClick={() => api.openServicePage(s.page).catch(failed("Couldn’t open the page"))}
    >
      {s.link}
      <ExternalLink size={12} aria-hidden />
    </button>
  );
}

/**
 * Saves a login (Metron), a Metron API token or an API key in the system keychain, for the address
 * shown. A saved secret is never displayed; Metron shows the saved user name.
 */
function CredentialDialog({ lookup, onClose, onSaved }: { lookup: Lookup | null; onClose: () => void; onSaved: (l: Lookup) => void }) {
  const [user, setUser] = useState("");
  const [password, setPassword] = useState("");
  const [key, setKey] = useState("");
  const [useToken, setUseToken] = useState(false);
  const l = lookup;
  const service = l && isService(l.kind) ? l.kind : null;
  const login = l?.credential === "login" && !useToken;

  // A fresh form each time it opens (Metron: the saved user name filled in).
  const [formFor, setFormFor] = useState<string | null>(null);
  if (l && formFor !== l.id) {
    setFormFor(l.id);
    setUser(l.account ?? "");
    setPassword("");
    setKey("");
    setUseToken(false);
  }
  const close = () => {
    setFormFor(null);
    onClose();
  };

  const save = useLookupChange(({ l }: { l: Lookup }) =>
    login ? api.providerSetLogin(l.id, l.keyFor ?? "", user, password) : api.providerSetKey(l.id, l.keyFor ?? "", key),
  );
  const canSave = login ? !!user.trim() && !!password : !!key.trim();
  const what = login ? "login" : l?.credential === "login" ? "API token" : "API key";
  const submit = () => {
    if (!l || !canSave) return;
    save.mutate(
      { l },
      {
        onSuccess: (list) => {
          toast({ tone: "success", title: login ? `Signed in to ${l.name} as ${user.trim()}` : `${what[0].toUpperCase()}${what.slice(1)} saved` });
          close();
          onSaved(list.lookups.find((x) => x.id === l.id) ?? l);
        },
        onError: failed(`Couldn’t save the ${what}`),
      },
    );
  };

  const title = !l ? "" : service ? `Your ${l.name} ${what}` : `Key for ${inSentence(l.name)}`;
  const official = service ? SERVICES[service].origin : null;
  const elsewhere = !!official && !!l?.keyFor && l.keyFor !== official;

  return (
    <Dialog
      open={!!l}
      onOpenChange={(o) => !o && close()}
      title={title}
      size="sm"
      footer={
        <>
          <div className="spacer" />
          <Button variant="secondary" onClick={close}>
            Cancel
          </Button>
          <Button variant="primary" disabled={!canSave} loading={save.isPending} onClick={submit}>
            Save {what}
          </Button>
        </>
      }
    >
      {l && (
        <form
          className="allow"
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          {service === "metron" && (
            <p>
              Metron answers with series, publisher and issue details. {login ? "Sign in with your Metron account." : "Paste an API token from your Metron account."}
            </p>
          )}
          {service === "comicvine" && <p>ComicVine answers with series, publisher and issue details. Paste the API key from your ComicVine account.</p>}
          {service === "tmdb" && (
            <p>TMDB answers with titles, years, genres, cast, episode names and posters. Paste the API key or the API read access token from your TMDB account.</p>
          )}
          {l.credential === "login" && l.hasCredential && (
            <p className="lookup__key">
              <KeyRound size={12} aria-hidden /> {l.account ? `Signed in as ${l.account}. Enter it again to change it.` : "An API token is saved. Enter a new one to replace it."}
            </p>
          )}
          {elsewhere && (
            <div className="notice notice--warning" role="note">
              <ShieldAlert size={16} className="notice__icon" aria-hidden />
              <div className="notice__body">
                <p>
                  This library sends it to <strong>{host(l.keyFor)}</strong>, not {host(official)}. Only continue if you trust whoever set up this library.
                </p>
              </div>
            </div>
          )}
          {login ? (
            <>
              <TextField label="User name" autoComplete="username" value={user} onChange={(e) => setUser(e.target.value)} data-autofocus={!user || undefined} />
              <TextField label="Password" type="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} data-autofocus={!!user || undefined} />
            </>
          ) : (
            <TextField
              label={what === "API token" ? "API token" : service ? "API key" : "Key"}
              type="password"
              autoComplete="off"
              value={key}
              onChange={(e) => setKey(e.target.value)}
              placeholder={l.hasCredential && l.credential !== "login" ? "A key is saved. Paste a new one to replace it." : "Paste it here"}
              data-autofocus
            />
          )}
          {service && (
            <div className="lookup-links">
              {(service === "comicvine" || service === "tmdb" || login) && <ServiceLink service={service} />}
              {service === "metron" && (
                <button type="button" className="lookup-link lookup-link--quiet" onClick={() => setUseToken(!useToken)}>
                  {useToken ? "Use your login instead" : "Use an API token instead"}
                </button>
              )}
            </div>
          )}
          {/* Enter saves (a form with two fields needs a submit button for that). */}
          <button type="submit" className="sr-only" tabIndex={-1} aria-hidden />
          <p className="field__hint">
            Saved in your computer’s keychain, never in the library folder. Only ever sent to <strong>{host(l.keyFor) || l.keyFor}</strong>.
            {service === "comicvine" && " For personal, non-commercial use (ComicVine’s terms)."}
          </p>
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
