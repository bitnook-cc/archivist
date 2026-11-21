import { Sparkles } from "lucide-react";
import { api, type LookupScope } from "../../api";
import { useProviders } from "../../api/queries";
import { askLabel } from "../../lib/lookups";
import { useBusy, useUI } from "../../state/store";
import { Button, toast, Tooltip } from "../../ui";

/**
 * "Ask Open Library about 34 items": shown only when at least one look-up is allowed on this
 * computer. The tooltip says what is sent where.
 */
export function AskLookupsButton({ scope, count, single, size = "md" }: { scope: LookupScope; count: number; single?: boolean; size?: "sm" | "md" }) {
  const providers = useProviders();
  const busy = useBusy();
  const running = useUI((s) => !!s.lookup);
  const ready = providers.data?.lookups.filter((l) => l.ready) ?? [];
  if (!ready.length || count <= 0) return null;
  const ask = () => {
    useUI.getState().setLookupDone(null);
    api.providersRun(scope).catch((e) => toast({ tone: "error", title: "Couldn’t ask right now", description: String(e) }));
  };
  const tip = busy ? (running ? "A look-up is already running." : "You can ask as soon as Archivist has finished with your files.") : ready.map((l) => `${l.name}: ${l.summary}`).join(" ");
  return (
    <Tooltip content={tip}>
      <span>
        <Button size={size} variant="secondary" icon={<Sparkles size={size === "sm" ? 14 : 15} />} disabled={busy} onClick={ask}>
          {askLabel(ready, count, single)}
        </Button>
      </span>
    </Tooltip>
  );
}
