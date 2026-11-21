import { History, TriangleAlert, Undo2, Wand2 } from "lucide-react";
import { useState } from "react";
import type { HistoryEntry } from "../../api";
import { useHistory, useUndo } from "../../api/queries";
import { formatDate, plural, relativeTime } from "../../lib/format";
import { useUI } from "../../state/store";
import { Badge, Button, Dialog, EmptyState, Loading, toast, Toolbar } from "../../ui";
import "./history.css";

export function HistoryScreen() {
  const history = useHistory();
  const undo = useUndo();
  const openSheet = useUI((s) => s.openSheet);
  const [confirm, setConfirm] = useState<HistoryEntry | null>(null);

  return (
    <>
      <Toolbar>
        <div className="toolbar__title">
          <h1>History</h1>
        </div>
      </Toolbar>
      <div className="history">
        {history.isLoading ? (
          <Loading />
        ) : history.isError ? (
          <EmptyState icon={<TriangleAlert size={26} />} title="Couldn't load history">{String(history.error)}</EmptyState>
        ) : !history.data?.length ? (
          <EmptyState
            icon={<History size={26} />}
            title="Nothing organized yet"
            action={<Button variant="primary" icon={<Wand2 size={15} />} onClick={() => openSheet("organize")}>Organize…</Button>}
          >
            Each time you organize, it’s recorded here so you can undo it later.
          </EmptyState>
        ) : (
          <div className="history__inner">
            <p className="history__intro">Every organize run is recorded. Undo puts files back exactly where they were.</p>
            <ul role="list" className="history__list card">
              {history.data.map((h) => (
                <li key={h.id} className="hrow">
                  <div className={["hrow__icon", h.status === "undone" && "is-undone"].filter(Boolean).join(" ")}>
                    {h.status === "undone" ? <Undo2 size={16} /> : <Wand2 size={16} />}
                  </div>
                  <div className="hrow__main">
                    <p className="hrow__title">
                      Moved {plural(h.moves, "file")} into {plural(h.folders, "folder")}
                    </p>
                    <p className="hrow__meta">
                      <span title={formatDate(h.appliedAt)}>{relativeTime(h.appliedAt)}</span> · {h.summary}
                    </p>
                  </div>
                  {h.status === "undone" ? (
                    <Badge>Undone</Badge>
                  ) : h.status === "partial" ? (
                    <Badge tone="warning">Partly done</Badge>
                  ) : (
                    <Button size="sm" variant="secondary" icon={<Undo2 size={14} />} onClick={() => setConfirm(h)} loading={undo.isPending && undo.variables === h.id}>
                      Undo
                    </Button>
                  )}
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
      <Dialog
        open={!!confirm}
        onOpenChange={(o) => !o && setConfirm(null)}
        size="sm"
        title="Undo this organize?"
        description={confirm ? `${plural(confirm.moves, "file")} will be moved back to where they were before ${relativeTime(confirm.appliedAt)}.` : undefined}
        footer={
          <>
            <Button variant="secondary" onClick={() => setConfirm(null)}>Cancel</Button>
            <Button
              variant="primary"
              autoFocus
              onClick={() => {
                const h = confirm!;
                setConfirm(null);
                undo.mutate(h.id, {
                  onSuccess: () => toast({ tone: "success", title: "Undone", description: `${plural(h.moves, "file")} moved back.` }),
                  onError: (e) => toast({ tone: "error", title: "Couldn't undo", description: String(e) }),
                });
              }}
            >
              Undo
            </Button>
          </>
        }
      >
        <p className="muted" style={{ fontSize: "var(--text-md)" }}>Files you’ve changed since then are left alone.</p>
      </Dialog>
    </>
  );
}
