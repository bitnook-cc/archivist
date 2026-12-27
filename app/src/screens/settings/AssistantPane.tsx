import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, Eye, EyeOff, Plus, X } from "lucide-react";
import { useState } from "react";
import { api, type AssistantStatus, type LibrarySettings, type McpClient, type McpClientId } from "../../api";
import { invalidateLibrary } from "../../api/queries";
import { isVideoLibrary, plural, pluralType } from "../../lib/format";
import { useBusy, useUI } from "../../state/store";
import { Button, IconButton, Switch, TextField, toast } from "../../ui";

interface PaneProps {
  draft: LibrarySettings;
  update: (p: Partial<LibrarySettings>) => void;
}

/** An example of a type of one’s own. */
const NEW_TYPE: Record<string, string> = { ttrpg: "Sea chart", comics: "Artbook", books: "Poetry", movies: "Documentary", tv: "Miniseries" };

/**
 * Settings › Types: the kinds of item this library holds (a closed list, design §4.2), the user's
 * own added to the preset's, and which ones the lists leave out (maps, tokens).
 */
export function TypesPane({ draft, update }: PaneProps) {
  const [name, setName] = useState("");
  const types = draft.types ?? [];
  const hidden = draft.hiddenTypes ?? [];
  const taken = (n: string) => types.some((t) => t.toLowerCase() === n.trim().toLowerCase());
  const add = () => {
    const n = name.trim();
    if (!n || taken(n)) return;
    update({ types: [...types, n] });
    setName("");
  };
  const toggleHidden = (t: string) => update({ hiddenTypes: hidden.includes(t) ? hidden.filter((h) => h !== t) : [...hidden, t] });
  return (
    <div className="pane">
      <header className="pane__head">
        <h2>Types</h2>
        <p>
          What kind of thing each item is. Archivist sets the obvious ones from names{draft.kind === "ttrpg" ? " (a Maps folder holds maps)" : ""}, the
          assistant and you the rest. An item has one type.
        </p>
      </header>
      <ul role="list" className="rules">
        {types.length === 0 && <li className="rules__empty">This library has no types yet.</li>}
        {types.map((t) => {
          const isHidden = hidden.includes(t);
          return (
            <li key={t} className="rule">
              <span className={isHidden ? "muted" : undefined}>{t}</span>
              <IconButton
                label={isHidden ? `Show ${pluralType(t)} in the library` : `Hide ${pluralType(t)} from the library`}
                icon={isHidden ? <EyeOff size={14} /> : <Eye size={14} />}
                size="sm"
                active={isHidden}
                onClick={() => toggleHidden(t)}
              />
              <IconButton
                label={`Remove the type ${t}`}
                icon={<X size={14} />}
                size="sm"
                onClick={() => update({ types: types.filter((x) => x !== t), hiddenTypes: hidden.filter((h) => h !== t) })}
              />
            </li>
          );
        })}
      </ul>
      <form
        className="rules__add"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <TextField aria-label="A new type" value={name} onChange={(e) => setName(e.target.value)} placeholder={NEW_TYPE[draft.kind] ?? "Magazine"} wrapClassName="rules__field" />
        <Button type="submit" icon={<Plus size={15} />} disabled={!name.trim() || taken(name)}>
          Add
        </Button>
      </form>
      <p className="field__hint">Hidden types stay out of the lists and the search until you choose Show them, or pick the type under Browse by.</p>
    </div>
  );
}

const TAG_EXAMPLE: Record<string, string> = { ttrpg: "what a map shows", comics: "the characters", movies: "the genre", tv: "the genre", books: "the subject" };

const quote = (s: string) => (/[\s"]/.test(s) ? `"${s.replace(/"/g, '\\"')}"` : s);

function copy(text: string, what: string) {
  navigator.clipboard
    ?.writeText(text)
    .then(() => toast({ tone: "success", title: `Copied ${what}` }))
    .catch((e) => toast({ tone: "error", title: "Couldn’t copy that", description: String(e) }));
}

/**
 * Settings › Assistant (design §7.5): an MCP client such as Claude works through the library's items
 * and describes them. Shows how to connect it, lets it read the files on this computer (or not), how
 * far it got, and forgets its answers.
 */
export function AssistantPane() {
  const library = useUI((s) => s.library)!;
  const qc = useQueryClient();
  const busy = useBusy();
  const video = isVideoLibrary(library.kind);
  const key = ["lib", library.root, "assistant"];
  const status = useQuery({ queryKey: key, queryFn: () => api.assistantStatus(), refetchInterval: 5000 });
  const [saving, setSaving] = useState(false);
  const [resetting, setResetting] = useState(false);
  const set = (s: AssistantStatus) => qc.setQueryData(key, s);

  const allow = (on: boolean) => {
    setSaving(true);
    api
      .assistantAllow(on)
      .then(set)
      .catch((e) => toast({ tone: "error", title: "Couldn’t change that", description: String(e) }))
      .finally(() => setSaving(false));
  };
  const reset = () => {
    setResetting(true);
    api
      .assistantReset()
      .then((n) => {
        toast({ tone: "success", title: "Forgot the assistant’s answers", description: `${plural(n, "tag")} removed. Every item is to do again.` });
        void invalidateLibrary();
      })
      .catch((e) => toast({ tone: "error", title: "Couldn’t do that", description: String(e) }))
      .finally(() => setResetting(false));
  };

  const s = status.data;
  const command = s ? [s.command, ...s.args].map(quote).join(" ") : "";
  const desktop = s ? JSON.stringify({ mcpServers: { archivist: { command: s.command, args: s.args } } }, null, 2) : "";
  const left = s ? s.progress.items - s.progress.done - s.progress.queued : 0;
  return (
    <div className="pane">
      <header className="pane__head">
        <h2>Assistant</h2>
        <p>
          Let an AI app that speaks MCP, such as Claude or Codex, work through your libraries and describe each item: its type, tags such as{" "}
          {TAG_EXAMPLE[library.kind] ?? "the genre"}, and details like {video ? "the year" : "the series"}. Its answers apply right away and are marked as the assistant’s, so you can take them all back.
        </p>
      </header>
      {s && (
        <>
          <div className="lookups__auto">
            <div>
              <span className="field__label">Let the assistant read this library’s files</span>
              <p className="field__hint">
                On this computer only. Off, it sees titles, folders, types and tags, but not what’s inside the files.{" "}
                {video ? "Videos are never read, only the .nfo files beside them." : "On, it reads the first pages of a document, or sees the pictures of an image."}
              </p>
            </div>
            <Switch label="Let the assistant read this library’s files" checked={s.allowed} onChange={(v) => !saving && allow(v)} />
          </div>
          <p className="assistant__progress" role="status">
            {s.progress.items === 0
              ? "Nothing to describe yet."
              : left > 0
                ? `${plural(s.progress.done, "item")} of ${s.progress.items} described, ${left} to do.`
                : `Every item is described (${s.progress.items}).`}
            {s.progress.queued > 0 && ` ${s.progress.queued} waiting to be applied.`}
          </p>
          <McpClients />
          <details className="assistant__other">
            <summary>Another app that speaks MCP</summary>
            <p className="field__hint">Most apps take one of these. It works for all your libraries.</p>
            <div className="field">
              <span className="field__label">Command</span>
              <div className="assistant__code">
                <code data-selectable>{command}</code>
                <IconButton label="Copy the command" icon={<Copy size={14} />} size="sm" onClick={() => copy(command, "the command")} />
              </div>
            </div>
            <div className="field">
              <span className="field__label">Configuration</span>
              <div className="assistant__code">
                <pre data-selectable>{desktop}</pre>
                <IconButton label="Copy the configuration" icon={<Copy size={14} />} size="sm" onClick={() => copy(desktop, "the configuration")} />
              </div>
            </div>
          </details>
          <div className="field">
            <span className="field__label">Start over</span>
            <p className="field__hint">Takes away every tag and detail the assistant gave, and puts every item back on its list.</p>
            <div>
              <Button variant="secondary" onClick={reset} loading={resetting} disabled={busy || s.progress.done === 0}>
                Forget the assistant’s answers
              </Button>
            </div>
          </div>
        </>
      )}
      {status.isError && <p className="muted">Couldn’t read the assistant’s status: {String(status.error)}</p>}
    </div>
  );
}

const CONNECTION_TEXT: Record<McpClient["connection"], string> = {
  yes: "Connected",
  outdated: "Set up another way",
  no: "Not set up",
};

/** The AI apps that can start Archivist's MCP server, each with a button that sets it up. */
function McpClients() {
  const qc = useQueryClient();
  const key = ["assistant-clients"];
  const clients = useQuery({ queryKey: key, queryFn: () => api.assistantClients() });
  const [working, setWorking] = useState<McpClientId | null>(null);
  const connect = (c: McpClient) => {
    setWorking(c.id);
    api
      .assistantConnect(c.id)
      .then((r) => {
        qc.setQueryData(key, r.clients);
        toast({ tone: "success", title: `Archivist is in ${c.name}`, description: `${c.then} Then ask it to describe the items in your Archivist library.`, duration: 8000 });
      })
      .catch((e) => toast({ tone: "error", title: `Couldn’t add Archivist to ${c.name}`, description: String(e), duration: 12000 }))
      .finally(() => setWorking(null));
  };
  return (
    <div className="field">
      <span className="field__label">Connect an AI app</span>
      <p className="field__hint">One set-up covers all your libraries, including ones you add later. Archivist keeps a copy of any settings file it changes.</p>
      {clients.isError && <p className="muted">Couldn’t look for AI apps: {String(clients.error)}</p>}
      {clients.data && (
        <ul className="assistant__apps" role="list">
          {clients.data.map((c) => (
            <li key={c.id} className="assistant__app">
              <span className="assistant__app-name">{c.name}</span>
              <span className={`assistant__app-state${c.connection === "yes" ? " is-connected" : ""}`}>
                {c.connection === "yes" && <Check size={14} aria-hidden />}
                {c.connection === "no" && !c.found ? "Not found on this computer" : CONNECTION_TEXT[c.connection]}
              </span>
              {c.connection !== "yes" && (
                <Button size="sm" variant={c.found ? "secondary" : "ghost"} loading={working === c.id} disabled={working != null} onClick={() => connect(c)}>
                  {c.connection === "outdated" ? "Update" : "Add"}
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
