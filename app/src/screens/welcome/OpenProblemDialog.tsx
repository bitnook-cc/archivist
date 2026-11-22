import { useState } from "react";
import { api, type OpenOutcome } from "../../api";
import { formatDate, relativeTime } from "../../lib/format";
import { handleOutcome, openLibraryAt, whileSwitching } from "../../state/openFlow";
import { useUI } from "../../state/store";
import { Button, Dialog, toast } from "../../ui";

const RESTORED = { tone: "success" as const, title: "Backup restored", description: "Checking your files for anything newer…" };

/** Restore backup `id` of the library at `root` (`force`: although another computer seems to have it open). */
async function restore(root: string, id: string, force = false) {
  try {
    const outcome = await whileSwitching(() => api.libraryRestoreBackup(root, id, force));
    if (await handleOutcome(root, outcome, id)) toast(RESTORED);
  } catch (e) {
    toast({ tone: "error", title: "Couldn’t restore the backup", description: String(e) });
  }
}

/** Start new, empty records for a library whose records are missing. */
async function startNew(root: string) {
  try {
    const outcome = await whileSwitching(() => api.libraryNewCatalog(root));
    if (await handleOutcome(root, outcome)) toast({ tone: "success", title: "New records started", description: "Archivist is looking through your files again." });
  } catch (e) {
    toast({ tone: "error", title: "Couldn’t start new records", description: String(e) });
  }
}

/** Title and explanation for records that can't be used. */
export function damagedText(outcome: Extract<OpenOutcome, { kind: "catalog-damaged" }>): { title: string; text: string } {
  const b = outcome.backup;
  const when = b ? `${relativeTime(b.createdAt)} (${formatDate(b.createdAt)})` : "";
  if (outcome.missing)
    return {
      title: "This library’s records are missing",
      text: b
        ? `They may have been deleted, or not be synced to this computer yet. Archivist can go back to its latest backup, from ${when}, or start new, empty records and look through your files again (your earlier decisions would be lost).`
        : "They may have been deleted, or not be synced to this computer yet. If they are still syncing, wait and try again. Otherwise Archivist can start new, empty records and look through your files again.",
    };
  return {
    title: outcome.wrongLibrary ? "This folder has another library’s records" : "Archivist can’t read its records for this library",
    text: b
      ? `Archivist can go back to its latest backup, from ${when}, and then check your files for anything newer.`
      : "There is no backup yet. Please ask for help before removing anything in the .archivist folder.",
  };
}

/** Another computer has the library open (D2), or its records are damaged or missing (D3). */
export function OpenProblemDialog() {
  const problem = useUI((s) => s.openProblem);
  const setProblem = useUI((s) => s.setOpenProblem);
  // Which button is at work ("open", "restore", "new"), if any.
  const [busy, setBusy] = useState<string | null>(null);
  const working = busy !== null;
  if (!problem) return null;
  const { root, outcome, restoreId } = problem;
  const close = () => !working && setProblem(null);

  const run = async (which: string, fn: () => Promise<unknown>) => {
    setBusy(which);
    try {
      await fn();
    } finally {
      setBusy(null);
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
            <Button variant="primary" loading={working} onClick={() => run("open", () => (restoreId ? restore(root, restoreId, true) : openLibraryAt(root, true)))}>
              {restoreId ? "Restore anyway" : "Open anyway"}
            </Button>
          </>
        }
      >
        <p className="muted" style={{ fontSize: "var(--text-md)" }}>
          Close Archivist on {outcome.host} first. If that computer is switched off, Archivist crashed there, or syncing is behind, you can{" "}
          {restoreId ? "restore the backup" : "open it"} here anyway.
        </p>
      </Dialog>
    );
  }

  const b = outcome.backup;
  const t = damagedText(outcome);
  return (
    <Dialog
      open
      onOpenChange={(o) => !o && close()}
      // Room for three buttons when both ways out are offered.
      size={outcome.missing && b ? "md" : "sm"}
      locked={working}
      title={t.title}
      description="These records are where Archivist remembers your decisions: places, names and what you’ve organized. Your files themselves are safe."
      footer={
        <>
          <Button variant="secondary" onClick={close} autoFocus={!b && !outcome.missing}>
            {b || outcome.missing ? "Not now" : "Close"}
          </Button>
          <div className="spacer" />
          {outcome.missing && (
            <Button variant={b ? "secondary" : "primary"} autoFocus={!b} loading={busy === "new"} disabled={working} onClick={() => run("new", () => startNew(root))}>
              Start new, empty records
            </Button>
          )}
          {b && (
            <Button variant="primary" autoFocus loading={busy === "restore"} disabled={working} onClick={() => run("restore", () => restore(root, b.id))}>
              Restore the latest backup
            </Button>
          )}
        </>
      }
    >
      <p className="muted" style={{ fontSize: "var(--text-md)" }}>
        {t.text}
      </p>
    </Dialog>
  );
}
