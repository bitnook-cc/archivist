import { Sparkles, X } from "lucide-react";
import { useState } from "react";
import { api, type LookupProgress } from "../../api";
import { useProviders } from "../../api/queries";
import { inSentence, resultText, setupHint, skippedText, waitingForSetup } from "../../lib/lookups";
import { useUI } from "../../state/store";
import { Button, IconButton, ProgressBar, Spinner } from "../../ui";

/** What the look-up is doing, in plain words. */
export function lookupLabel(p: LookupProgress) {
  if (p.phase === "analyzing") return "Sorting in the new suggestions…";
  const of = p.total ? ` ${p.done.toLocaleString()} of ${p.total.toLocaleString()}` : "";
  if (p.phase === "covers") return `Getting covers from ${p.lookup ?? "the look-up"}…${of}`;
  return `Asking ${p.lookup ? inSentence(p.lookup) : "the look-up"}…${of}`;
}

/** A running look-up, or how the last one went. */
export function LookupBanner() {
  const lookup = useUI((s) => s.lookup);
  return lookup ? <LookupProgressBanner p={lookup} /> : <LookupResultBanner />;
}

function LookupProgressBanner({ p }: { p: LookupProgress }) {
  return (
    <div className="scan-banner" role="status" aria-live="polite">
      <Spinner size={14} />
      <span className="scan-banner__label">{lookupLabel(p)}</span>
      <div className="scan-banner__bar">
        <ProgressBar value={p.total ? p.done : undefined} max={p.total || 1} size="sm" label="Look-up progress" />
      </div>
      <Button size="sm" variant="ghost" onClick={() => api.providersCancel()}>
        Stop
      </Button>
    </div>
  );
}

function LookupResultBanner() {
  const done = useUI((s) => s.lookupDone);
  const setDone = useUI((s) => s.setLookupDone);
  const go = useUI((s) => s.go);
  const view = useUI((s) => s.view);
  const openSettings = useUI((s) => s.openSettings);
  if (!done?.result) return null;
  const r = done.result;
  const onReview = view.kind === "list" && view.list === "review";
  const hasDetails = r.failures.length > 0 || r.notAllowed.length > 0;
  return (
    <div className="notice" role="status">
      <Sparkles size={16} className="notice__icon" aria-hidden />
      <div className="notice__body">
        <strong>{done.automatic ? "Looked up the new items after the scan" : `Asked ${r.askedLookups.map(inSentence).join(" and ") || "the look-ups"}`}</strong>
        <p>{resultText(r, done.phase === "cancelled")}</p>
        {(r.missingCredential ?? []).map((m) => (
          <div key={m.id} className="notice__skipped">
            <span>{skippedText(m)}</span>
            <Button size="sm" variant="secondary" onClick={() => openSettings("lookups", m.id)}>
              {m.credential === "login" ? "Add login…" : "Add API key…"}
            </Button>
          </div>
        ))}
        {hasDetails && (
          <details className="notice__details">
            <summary>Details</summary>
            <ul role="list">
              {r.notAllowed.length > 0 && <li>Not asked, because they aren’t allowed on this computer: {r.notAllowed.join(", ")}</li>}
              {r.failures.map((f) => (
                <li key={f.lookup + f.path}>
                  <span className="mono">{f.path}</span> — {f.message}
                </li>
              ))}
              {r.failed > r.failures.length && <li>…and {(r.failed - r.failures.length).toLocaleString()} more</li>}
            </ul>
          </details>
        )}
        {r.touched > 0 && !onReview && (
          <div className="notice__actions">
            <Button size="sm" variant="secondary" onClick={() => (setDone(null), go({ kind: "list", list: "review" }))}>
              Review suggestions
            </Button>
          </div>
        )}
      </div>
      <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={() => setDone(null)} />
    </div>
  );
}

const hintKey = (root: string) => `archivist.lookupHint.${root}`;

export function hintDismissed(root: string) {
  try {
    return localStorage.getItem(hintKey(root)) === "1";
  } catch {
    return false;
  }
}

/**
 * A calm, one-line note when the library defines look-ups that aren't set up on this computer yet
 * (a login or key missing, or not allowed: they never run until allowed, review D1). Shown on the
 * library grid only, once no scan or other notice is showing, and dismissed per library. The
 * toolbar's "Ask …" stays hidden until one is ready, so this is the pointer to Settings.
 */
export function LookupHint() {
  const root = useUI((s) => s.library?.root ?? "");
  const openSettings = useUI((s) => s.openSettings);
  const providers = useProviders(!!root);
  const [dismissed, setDismissed] = useState<string | null>(null);
  if (!root || dismissed === root || hintDismissed(root)) return null;
  const waiting = waitingForSetup(providers.data?.lookups ?? []);
  if (!waiting.length) return null;
  const dismiss = () => {
    try {
      localStorage.setItem(hintKey(root), "1");
    } catch {
      /* ignore */
    }
    setDismissed(root);
  };
  const names = waiting.map((l) => l.name);
  return (
    <div className="lookup-hint" role="note">
      <Sparkles size={14} aria-hidden />
      <span title={setupHint(names)}>{hintText(names)}</span>
      <Button size="sm" variant="ghost" onClick={() => (dismiss(), openSettings("lookups"))}>
        Set up…
      </Button>
      <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismiss} />
    </div>
  );
}

/** "Online look-ups (Metron, ComicVine) can help name your files." */
function hintText(names: string[]) {
  const list = names.length <= 2 ? names.join(" and ") : `${names.slice(0, 2).join(", ")} and more`;
  return `Online look-ups (${list}) can help name your files.`;
}
