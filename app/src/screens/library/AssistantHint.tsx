// A one-line pointer to Settings › Assistant (design §7.5): Claude (over MCP) can describe the
// library's items, but nothing in the library says so. Shown until the assistant has described
// something or the hint is dismissed (per library), and only when no other bar is showing.
import { Bot, X } from "lucide-react";
import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "../../api";
import { useProviders } from "../../api/queries";
import { waitingForSetup } from "../../lib/lookups";
import { useUI } from "../../state/store";
import { Button, IconButton } from "../../ui";
import { hintDismissed as lookupHintDismissed } from "./LookupBanner";

const hintKey = (root: string) => `archivist.assistantHint.${root}`;

function dismissedHere(root: string) {
  try {
    return localStorage.getItem(hintKey(root)) === "1";
  } catch {
    return false;
  }
}

export function AssistantHint() {
  const root = useUI((s) => s.library?.root ?? "");
  const organize = useUI((s) => s.library?.organize ?? false);
  const openSettings = useUI((s) => s.openSettings);
  const [dismissed, setDismissed] = useState<string | null>(null);
  const hidden = !root || dismissed === root || dismissedHere(root);
  // The same query as Settings › Assistant, so the two share what they know.
  const status = useQuery({ queryKey: ["lib", root, "assistant"], queryFn: () => api.assistantStatus(), enabled: !hidden });
  const providers = useProviders(!hidden && organize);
  if (hidden) return null;
  // One hint at a time: look-ups waiting to be set up come first.
  if (organize && !lookupHintDismissed(root) && waitingForSetup(providers.data?.lookups ?? []).length) return null;
  const p = status.data?.progress;
  // Nothing to describe, or the assistant is already at work.
  if (!p || p.items === 0 || p.done > 0 || p.queued > 0) return null;
  const dismiss = () => {
    try {
      localStorage.setItem(hintKey(root), "1");
    } catch {
      /* ignore */
    }
    setDismissed(root);
  };
  return (
    <div className="lookup-hint" role="note">
      <Bot size={14} aria-hidden />
      <span>Claude can describe your items: what each one is, what a map shows, its series and more.</span>
      <Button size="sm" variant="ghost" onClick={() => (dismiss(), openSettings("assistant"))}>
        Set up…
      </Button>
      <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismiss} />
    </div>
  );
}
