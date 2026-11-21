import { useState } from "react";
import { api } from "../../api";
import { formatDate, relativeTime } from "../../lib/format";
import { handleOutcome, openLibraryAt } from "../../state/openFlow";
import { useUI } from "../../state/store";
import { Button, Dialog, toast } from "../../ui";
import { ImportDialog } from "./ImportDialog";

/** Another computer has the library open (D2), its catalog can't be read (D3), or it is a Library Desk library (import). */
export function OpenProblemDialog() {
  const problem = useUI((s) => s.openProblem);
  const setProblem = useUI((s) => s.setOpenProblem);
  const [working, setWorking] = useState(false);
  if (!problem) return null;
  const { root, outcome } = problem;
  if (outcome.kind === "legacy") return <ImportDialog key={root} root={root} legacy={outcome.legacy} />;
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
      title={outcome.wrongLibrary ? "This folder has another library’s records" : "Archivist can’t read its records for this library"}
      description="These records are where Archivist remembers your decisions: places, names and what you’ve organized. Your files themselves are safe."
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
        {b
          ? `Archivist can go back to its latest backup, from ${relativeTime(b.createdAt)} (${formatDate(b.createdAt)}), and then check your files for anything newer.`
          : "There is no backup yet. Please ask for help before removing anything in the .archivist folder."}
      </p>
    </Dialog>
  );
}
