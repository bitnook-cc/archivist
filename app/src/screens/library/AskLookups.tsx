import { Sparkles } from "lucide-react";
import { useEffect, useState } from "react";
import { api, type LookupScope } from "../../api";
import { useProviders } from "../../api/queries";
import { plural } from "../../lib/format";
import { askLabel, listNames, whoIsAsked } from "../../lib/lookups";
import { useBusy, useUI } from "../../state/store";
import { Button, Dialog, IconButton, toast, Tooltip } from "../../ui";

/** Below this width the toolbar button shrinks to an icon and "Ask" (the tooltip says the rest). */
const NARROW = "(max-width: 999px)";
/** Below this one "Ask TMDB…" on All items is only an icon: that toolbar is the fullest. */
const FULL = "(max-width: 1339px)";

function useNarrowToolbar(query = NARROW) {
  const [narrow, setNarrow] = useState(() => typeof window !== "undefined" && !!window.matchMedia?.(query).matches);
  useEffect(() => {
    const m = window.matchMedia?.(query);
    if (!m) return;
    const on = () => setNarrow(m.matches);
    m.addEventListener("change", on);
    return () => m.removeEventListener("change", on);
  }, [query]);
  return narrow;
}

/** Start a look-up; its progress and result show in the banner. */
function startLookup(scope: LookupScope) {
  useUI.getState().setLookupDone(null);
  api.providersRun(scope).catch((e) => toast({ tone: "error", title: "Couldn’t ask right now", description: String(e) }));
}

const busyHint = (running: boolean) => (running ? "A look-up is already running." : "You can ask as soon as Archivist has finished with your files.");

/**
 * "Ask Open Library about 34 items": shown only when at least one look-up is ready (allowed on this
 * computer, with its login or key). The tooltip says what is sent where. In a narrow window the toolbar button is just
 * "Ask", with the full label in its tooltip.
 */
export function AskLookupsButton({ scope, count, single, size = "md" }: { scope: LookupScope; count: number; single?: boolean; size?: "sm" | "md" }) {
  const providers = useProviders();
  const busy = useBusy();
  const running = useUI((s) => !!s.lookup);
  const narrow = useNarrowToolbar();
  const ready = providers.data?.lookups.filter((l) => l.ready) ?? [];
  if (!ready.length || count <= 0) return null;
  const label = askLabel(ready, count, single);
  const short = narrow && size === "md";
  const why = busy ? busyHint(running) : ready.map((l) => `${l.name}: ${l.summary}`).join(" ");
  const tip = short ? `${label}. ${why}` : why;
  return (
    <Tooltip content={tip}>
      <span>
        <Button size={size} variant="secondary" icon={<Sparkles size={size === "sm" ? 14 : 15} />} disabled={busy} onClick={() => startLookup(scope)} aria-label={short ? label : undefined}>
          {short ? "Ask" : label}
        </Button>
      </span>
    </Tooltip>
  );
}

/**
 * "Ask TMDB…" on All items: the whole library, items that are already filed included. That can be
 * thousands of requests, so it says what happens first. Shown, like the other button, only when a
 * look-up is ready.
 */
export function AskAllButton({ count }: { count: number }) {
  const providers = useProviders();
  const busy = useBusy();
  const running = useUI((s) => !!s.lookup);
  const narrow = useNarrowToolbar(FULL);
  const [open, setOpen] = useState(false);
  const ready = providers.data?.lookups.filter((l) => l.ready) ?? [];
  if (!ready.length || count <= 0) return null;
  const label = `Ask ${whoIsAsked(ready)}`;
  // A model on this computer costs nothing; one elsewhere usually does.
  const paid = ready.filter((l) => l.kind === "llm" && !l.local);
  return (
    <>
      {narrow ? (
        <IconButton label={busy ? busyHint(running) : `${label} (the whole library)`} icon={<Sparkles size={16} />} disabled={busy} onClick={() => setOpen(true)} />
      ) : (
        <Tooltip content={busy ? busyHint(running) : `${label} about the whole library, filed items too`}>
          <span>
            <Button variant="secondary" icon={<Sparkles size={15} />} disabled={busy} onClick={() => setOpen(true)}>
              {label}…
            </Button>
          </span>
        </Tooltip>
      )}
      <Dialog
        open={open}
        onOpenChange={setOpen}
        size="sm"
        title={askLabel(ready, count) + "?"}
        footer={
          <>
            <Button variant="ghost" onClick={() => setOpen(false)}>
              Cancel
            </Button>
            <div className="spacer" />
            <Button
              variant="primary"
              disabled={busy}
              data-autofocus
              onClick={() => {
                setOpen(false);
                startLookup({ kind: "all" });
              }}
            >
              Ask
            </Button>
          </>
        }
      >
        <p>Items that are already filed stay where they are. They can get tags, details and a cover if they have none.</p>
        <p className="muted">Answers Archivist already has are used again. A large library can take a while; you can stop at any time.</p>
        {paid.length > 0 && <p>{`${listNames(paid.map((l) => l.name))} may charge your account for each of the ${plural(count, "item")}.`}</p>}
      </Dialog>
    </>
  );
}
