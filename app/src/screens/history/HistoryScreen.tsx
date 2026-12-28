import { Eraser, CirclePause, History, TriangleAlert, Undo2, Wand2 } from "lucide-react";
import { useState } from "react";
import type { FilingResult, HistoryEntry } from "../../api";
import { useHistory, useJournalStrays, useResume, useRollback, useUndo, settle } from "../../api/queries";
import { formatDate, plural, relativeTime } from "../../lib/format";
import { useBusy, useUI } from "../../state/store";
import { Badge, Button, Dialog, EmptyState, Loading, toast, Toolbar, Tooltip } from "../../ui";
import { pendingText } from "../organize/PendingPrompt";
import "./history.css";

function report(title: string) {
  return (r: FilingResult) => {
    if (r.failed.length) toast({ tone: "error", title: `${title}, except ${plural(r.failed.length, "file")}`, description: "Those files stayed where they were. Try again later." });
    else toast({ tone: "success", title });
  };
}

/** Copies of Organize records under another name (usually a sync service's conflict copies): a quiet word. */
export function StrayRecords() {
  const strays = useJournalStrays();
  const n = strays.data?.length ?? 0;
  if (!n) return null;
  return (
    <p className="history__intro muted" role="note">
      {n === 1 ? "There is a copy" : `There are ${n} copies`} of these records under another name, probably made by a sync service. Archivist
      ignores {n === 1 ? "it" : "them"}; you can delete {n === 1 ? "it" : "them"} from the library’s .archivist/journal folder:{" "}
      <span className="mono">{strays.data!.join(", ")}</span>
    </p>
  );
}

export function HistoryScreen() {
  const history = useHistory();
  const undo = useUndo();
  const resume = useResume();
  const rollback = useRollback();
  const scanning = useBusy();
  const openSheet = useUI((s) => s.openSheet);
  const [confirm, setConfirm] = useState<HistoryEntry | null>(null);
  // One run at a time: every other row waits (F9).
  const working = undo.isPending || resume.isPending || rollback.isPending;
  const runningId = undo.variables ?? resume.variables ?? rollback.variables;
  const fail = (e: unknown) => toast({ tone: "error", title: "That didn’t work", description: String(e) });

  return (
    <>
      <Toolbar>
        <div className="toolbar__title">
          <h1>History</h1>
        </div>
        {history.data?.some((h) => !h.catalogOnly) && (
          <Button variant="secondary" icon={<Eraser size={15} />} disabled={working || scanning} onClick={() => openSheet("leftovers")}>
            Clean up folders…
          </Button>
        )}
      </Toolbar>
      <div className="history">
        {history.isLoading ? (
          <Loading />
        ) : history.isError ? (
          <EmptyState icon={<TriangleAlert size={26} />} title="Couldn't load history">
            {String(history.error)}
          </EmptyState>
        ) : !history.data?.length ? (
          <EmptyState
            icon={<History size={26} />}
            title="Nothing organized yet"
            action={
              <Button variant="primary" icon={<Wand2 size={15} />} onClick={() => openSheet("organize")}>
                Organize…
              </Button>
            }
          >
            Each time you organize, it’s recorded here so you can undo it later.
          </EmptyState>
        ) : (
          <div className="history__inner">
            <p className="history__intro">Every organize run is recorded. Undo puts files back exactly where they were.</p>
            <StrayRecords />
            <ul role="list" className="history__list card">
              {history.data.map((h) => {
                const isRunning = working && runningId === h.id;
                const disabled = working || scanning;
                return (
                  <li key={h.id} className="hrow">
                    <div className={["hrow__icon", h.status === "undone" && "is-undone", h.status === "interrupted" && "is-paused"].filter(Boolean).join(" ")}>
                      {h.status === "undone" ? <Undo2 size={16} /> : h.status === "interrupted" ? <CirclePause size={16} /> : <Wand2 size={16} />}
                    </div>
                    <div className="hrow__main">
                      <p className="hrow__title">{h.summary}</p>
                      <p className="hrow__meta">
                        <span title={formatDate(h.appliedAt)}>{relativeTime(h.appliedAt)}</span>
                        {h.items > 0 && ` · ${plural(h.items, "item")}`}
                        {h.status === "partial" && ` · ${plural(h.failed, "file")} couldn’t be moved`}
                      </p>
                    </div>
                    {h.status === "undone" ? (
                      <Badge>Undone</Badge>
                    ) : h.status === "interrupted" ? (
                      <div className="hrow__actions">
                        <Badge tone="warning">Didn’t finish</Badge>
                        <Button size="sm" variant="ghost" disabled={disabled} loading={isRunning && rollback.isPending} onClick={() => settle(rollback.mutateAsync(h.id), { onSuccess: report("Put back"), onError: fail })}>
                          {pendingText(h).rollback}
                        </Button>
                        <Button size="sm" variant="secondary" disabled={disabled} loading={isRunning && resume.isPending} onClick={() => settle(resume.mutateAsync(h.id), { onSuccess: report("Finished"), onError: fail })}>
                          {pendingText(h).resume}
                        </Button>
                      </div>
                    ) : (
                      <div className="hrow__actions">
                        {h.status === "partial" && (
                          <Tooltip content="Some files couldn’t be moved. Organize again to try them once more.">
                            <span>
                              <Badge tone="warning">Partly done</Badge>
                            </span>
                          </Tooltip>
                        )}
                        <Button size="sm" variant="secondary" icon={<Undo2 size={14} />} disabled={disabled && !isRunning} loading={isRunning} onClick={() => setConfirm(h)}>
                          Undo
                        </Button>
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          </div>
        )}
      </div>
      <Dialog
        open={!!confirm}
        onOpenChange={(o) => !o && setConfirm(null)}
        size="sm"
        title="Undo this organize?"
        description={
          confirm
            ? confirm.catalogOnly
              ? `${plural(confirm.items, "item")} will go back to how they were before ${relativeTime(confirm.appliedAt)}.`
              : `${plural(confirm.moves, "file")} will be moved back to where they were before ${relativeTime(confirm.appliedAt)}.`
            : undefined
        }
        footer={
          <>
            <Button variant="secondary" onClick={() => setConfirm(null)}>
              Cancel
            </Button>
            <Button
              variant="primary"
              autoFocus
              disabled={working}
              onClick={() => {
                const h = confirm!;
                setConfirm(null);
                settle(undo.mutateAsync(h.id), { onSuccess: report("Undone"), onError: fail });
              }}
            >
              Undo
            </Button>
          </>
        }
      >
        <p className="muted" style={{ fontSize: "var(--text-md)" }}>
          Files you’ve changed since then are left alone.
        </p>
      </Dialog>
    </>
  );
}
