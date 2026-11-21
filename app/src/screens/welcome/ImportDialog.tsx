import { useEffect, useState } from "react";
import { api, type ImportProgress, type LegacyLibrary } from "../../api";
import { usePresets } from "../../api/queries";
import { plural } from "../../lib/format";
import { handleOutcome } from "../../state/openFlow";
import { useUI } from "../../state/store";
import { Button, Dialog, ProgressBar, toast } from "../../ui";

const of = (p: ImportProgress) => (p.total ? ` ${p.done.toLocaleString()} of ${p.total.toLocaleString()}` : "");

function progressLabel(p: ImportProgress | null) {
  switch (p?.phase) {
    case "importing":
      return `Bringing over your items…${of(p)}`;
    case "checking":
      return "Checking what's already in place…";
    case "scanning":
      return `Reading your files…${of(p)}`;
    default:
      return "Getting started…";
  }
}

/**
 * A folder organized with Library Desk (the earlier prototype): offer to bring it into Archivist,
 * then run the import with progress and open the library.
 */
export function ImportDialog({ root, legacy }: { root: string; legacy: LegacyLibrary }) {
  const setProblem = useUI((s) => s.setOpenProblem);
  const presets = usePresets();
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<ImportProgress | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    api
      .onImportProgress((p) => setProgress(p))
      .then((u) => (cancelled ? u() : (off = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  const close = () => !running && setProblem(null);
  const kindLabel = presets.data?.find((p) => p.id === legacy.preset)?.label;

  async function start() {
    setRunning(true);
    setError(null);
    setProgress(null);
    try {
      const r = await api.libraryImport(root);
      setRunning(false);
      if (await handleOutcome(root, r.outcome)) {
        const parts = [`${plural(r.items, "item")} came over.`];
        if (r.toOrganize) parts.push(`${plural(r.toOrganize, "item")} ${r.toOrganize === 1 ? "is" : "are"} ready to organize.`);
        if (r.notFound) parts.push(`${plural(r.notFound, "entry", "entries")} without files ${r.notFound === 1 ? "was" : "were"} left out.`);
        toast({ tone: "success", title: "Your library is in Archivist", description: parts.join(" ") });
      }
    } catch (e) {
      setRunning(false);
      const message = String(e);
      // Stopping on purpose needs no error message.
      if (message.startsWith("Stopped")) setProblem(null);
      else setError(message);
    }
  }

  return (
    <Dialog
      open
      onOpenChange={(o) => !o && close()}
      size="sm"
      locked={running}
      hideClose={running}
      title="This folder was organized with Library Desk"
      description="Bring it into Archivist? Your existing folders and choices are kept; the old file stays untouched."
      footer={
        running ? (
          <>
            <div className="spacer" />
            <Button variant="secondary" onClick={() => void api.libraryImportCancel()}>
              Stop
            </Button>
          </>
        ) : (
          <>
            <Button variant="secondary" onClick={close}>
              Not now
            </Button>
            <div className="spacer" />
            <Button variant="primary" autoFocus onClick={() => void start()}>
              {error ? "Try again" : "Bring it in"}
            </Button>
          </>
        )
      }
    >
      {running ? (
        <div className="import__progress" role="status" aria-live="polite">
          <p>{progressLabel(progress)}</p>
          <ProgressBar
            value={progress && progress.total && progress.phase !== "checking" ? progress.done : undefined}
            max={progress?.total || 1}
            label="Import progress"
          />
        </div>
      ) : (
        <>
          <ul role="list" className="import__counts">
            <li>
              <strong>{legacy.editions.toLocaleString()}</strong> {legacy.editions === 1 ? "item" : "items"}
            </li>
            <li>
              <strong>{legacy.files.toLocaleString()}</strong> {legacy.files === 1 ? "file" : "files"}
            </li>
            <li>
              <strong>{legacy.tags.toLocaleString()}</strong> {legacy.tags === 1 ? "tag" : "tags"}
            </li>
          </ul>
          <p className="muted import__note">
            {kindLabel ? `It becomes a ${kindLabel} library. ` : ""}Nothing on disk moves until you choose Organize.
          </p>
          {error && (
            <p className="import__error" role="alert">
              {error}
            </p>
          )}
        </>
      )}
    </Dialog>
  );
}
