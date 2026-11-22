import { useEffect, useState } from "react";
import { onInterrupted, type HistoryEntry } from "../../api";
import { usePendingJournals, useResume, useRollback, settle } from "../../api/queries";
import { plural } from "../../lib/format";
import { useBusy, useUI } from "../../state/store";
import { Button, Dialog, Spinner, toast } from "../../ui";

/** Plain words for an interrupted run: what happened, and what each button does. */
export function pendingText(h: HistoryEntry) {
  if (h.interrupted === "undo")
    return {
      title: "Undo didn’t finish",
      body: "Archivist was interrupted while putting files back. Finish putting them back, or keep them organized?",
      resume: "Finish putting back",
      rollback: "Keep them organized",
    };
  return {
    title: "Organizing didn’t finish",
    body: "Archivist was interrupted while organizing. Finish it, or put everything back?",
    resume: "Finish organizing",
    rollback: "Put everything back",
  };
}

/**
 * Offered when a library opens with an interrupted organize (design §8, step 5), and again
 * whenever a scan, assignment or organize is refused because of it.
 */
export function PendingPrompt() {
  const pending = usePendingJournals();
  const resume = useResume();
  const rollback = useRollback();
  const scanning = useBusy();
  const sheet = useUI((s) => s.sheet);
  const [dismissed, setDismissed] = useState(false);
  const { refetch } = pending;
  useEffect(
    () =>
      onInterrupted(() => {
        setDismissed(false);
        void refetch();
      }),
    [refetch],
  );
  const entry = pending.data?.[0];
  const working = resume.isPending || rollback.isPending;
  const open = !!entry && !dismissed && (!sheet || working);
  if (!entry) return null;
  const t = pendingText(entry);

  const done = (what: string) => ({
    onSuccess: (r: { failed: unknown[]; cancelled: boolean }) => {
      if (r.failed.length) toast({ tone: "error", title: `${what}, but ${plural(r.failed.length, "file")} couldn’t be moved`, description: "You can try again from History." });
      else toast({ tone: "success", title: what });
    },
    onError: (e: unknown) => toast({ tone: "error", title: "That didn’t work", description: String(e) }),
  });

  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !o && !working && setDismissed(true)}
      size="sm"
      locked={working}
      title={t.title}
      description={t.body}
      footer={
        working ? (
          <span className="org__foot-note">
            <Spinner size={14} /> Working…
          </span>
        ) : (
          <>
            <Button variant="ghost" onClick={() => setDismissed(true)}>
              Decide later
            </Button>
            <div className="spacer" />
            <Button variant="secondary" disabled={scanning} onClick={() => settle(rollback.mutateAsync(entry.id), done("Everything is back where it was"))}>
              {t.rollback}
            </Button>
            <Button variant="primary" autoFocus disabled={scanning} onClick={() => settle(resume.mutateAsync(entry.id), done("All organized"))}>
              {t.resume}
            </Button>
          </>
        )
      }
    >
      <p className="muted" style={{ fontSize: "var(--text-md)" }}>
        Nothing was lost or overwritten. You’ll also find this in History.
      </p>
    </Dialog>
  );
}
