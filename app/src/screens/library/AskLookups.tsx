import { Sparkles } from "lucide-react";
import { useEffect, useState } from "react";
import { api, type LookupScope } from "../../api";
import { useProviders } from "../../api/queries";
import { askLabel } from "../../lib/lookups";
import { useBusy, useUI } from "../../state/store";
import { Button, toast, Tooltip } from "../../ui";

/** Below this width the toolbar button shrinks to an icon and "Ask" (the tooltip says the rest). */
const NARROW = "(max-width: 999px)";

function useNarrowToolbar() {
  const [narrow, setNarrow] = useState(() => typeof window !== "undefined" && !!window.matchMedia?.(NARROW).matches);
  useEffect(() => {
    const m = window.matchMedia?.(NARROW);
    if (!m) return;
    const on = () => setNarrow(m.matches);
    m.addEventListener("change", on);
    return () => m.removeEventListener("change", on);
  }, []);
  return narrow;
}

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
  const ask = () => {
    useUI.getState().setLookupDone(null);
    api.providersRun(scope).catch((e) => toast({ tone: "error", title: "Couldn’t ask right now", description: String(e) }));
  };
  const label = askLabel(ready, count, single);
  const short = narrow && size === "md";
  const why = busy ? (running ? "A look-up is already running." : "You can ask as soon as Archivist has finished with your files.") : ready.map((l) => `${l.name}: ${l.summary}`).join(" ");
  const tip = short ? `${label}. ${why}` : why;
  return (
    <Tooltip content={tip}>
      <span>
        <Button size={size} variant="secondary" icon={<Sparkles size={size === "sm" ? 14 : 15} />} disabled={busy} onClick={ask} aria-label={short ? label : undefined}>
          {short ? "Ask" : label}
        </Button>
      </span>
    </Tooltip>
  );
}
