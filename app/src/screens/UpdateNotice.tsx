import { ArrowDownCircle } from "lucide-react";
import { useState } from "react";
import { useUpdate } from "../state/updates";
import { toast } from "../ui";

/** "Update available — Restart to update": a small line, shown only once the update is downloaded. */
export function UpdateNotice() {
  const status = useUpdate((s) => s.status);
  const version = useUpdate((s) => s.version);
  const restart = useUpdate((s) => s.restart);
  const [busy, setBusy] = useState(false);
  if (status !== "ready") return null;
  return (
    <div className="update-notice" role="status">
      <ArrowDownCircle size={15} aria-hidden />
      <span className="update-notice__text" title={version ? `Archivist ${version} is ready to install` : undefined}>
        Update ready
      </span>
      <button
        type="button"
        className="link update-notice__btn"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          restart()
            .catch((e) => toast({ title: "Not right now", description: String(e) }))
            .finally(() => setBusy(false));
        }}
      >
        Restart to update
      </button>
    </div>
  );
}
