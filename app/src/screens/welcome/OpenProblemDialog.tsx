import { useState } from "react";
import { api } from "../../api";
import { formatDate, relativeTime } from "../../lib/format";
import { handleOutcome, openLibraryAt } from "../../state/openFlow";
import { useUI } from "../../state/store";
import { Button, Dialog, toast } from "../../ui";

/** Another computer has the library open (D2), or its catalog can't be read (D3). */
export function OpenProblemDialog() {
  const problem = useUI((s) => s.openProblem);
  const setProblem = useUI((s) => s.setOpenProblem);
  const [working, setWorking] = useState(false);
  if (!problem) return null;
  const { root, outcome } = problem;
  const close = () => !working && setProblem(null);

  const run = async (fn: () => Promise<unknown>) => {
    setWorking(true);
    try {
      await fn();
    } finally {
      setWorking(false);
    }
  };

  if (outcome.kind === "open-elsewhere") {
    return (
      <Dialog
        open
        onOpenChange={(o) => !o && close()}
        size="sm"
        locked={working}
        title={`This library is open on ${outcome.host}`}
        description={`Archivist on ${outcome.host} was last active ${relativeTime(outcome.since)} (${formatDate(outcome.since)}). A library should be open on one computer at a time.`}
        footer={
          <>
            <Button variant="secondary" onClick={close} autoFocus>
              Cancel
            </Button>
            <div className="spacer" />
            <Button variant="primary" loading={working} onClick={() => run(() => openLibraryAt(root, true))}>
              Open anyway
            </Button>
          </>
        }
      >
        <p className="muted" style={{ fontSize: "var(--text-md)" }}>
          Close Archivist on {outcome.host} first. If that computer is switched off, Archivist crashed there, or syncing is behind, you can open it here anyway.
        </p>
      </Dialog>
    );
  }

  const b = outcome.backup;
  return (
    <Dialog
      open
      onOpenChange={(o) => !o && close()}
      size="sm"
      locked={working}
      title={outcome.wrongLibrary ? "This library’s catalog belongs to another library" : "This library’s catalog can’t be read"}
      description={
        b
          ? `Archivist keeps backups of the catalog. The latest one is from ${relativeTime(b.createdAt)} (${formatDate(b.createdAt)}). Your files are not touched; a scan afterwards catches up with anything newer.`
          : "Archivist has no backup of it yet. Your files are safe; ask for help before removing anything in the .archivist folder."
      }
      footer={
        <>
          <Button variant="secondary" onClick={close} autoFocus={!b}>
            {b ? "Not now" : "Close"}
          </Button>
          <div className="spacer" />
          {b && (
            <Button
              variant="primary"
              autoFocus
              loading={working}
              onClick={() =>
                run(async () => {
                  try {
                    if (await handleOutcome(root, await api.libraryRestoreBackup(root, b.id))) toast({ tone: "success", title: "Backup restored", description: "Checking your files for anything newer…" });
                  } catch (e) {
                    toast({ tone: "error", title: "Couldn't restore the backup", description: String(e) });
                  }
                })
              }
            >
              Restore the latest backup
            </Button>
          )}
        </>
      }
    >
      <p className="muted" style={{ fontSize: "var(--text-md)" }}>
        The catalog is where Archivist remembers your decisions: places, names and what you’ve organized.
      </p>
    </Dialog>
  );
}
