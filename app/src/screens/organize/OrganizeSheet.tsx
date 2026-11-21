import { ArrowRight, CheckCircle2, ChevronRight, Folder, FolderCheck, TriangleAlert, Undo2 } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { api, type HistoryEntry, type PlanPreview, type PlanProgress } from "../../api";
import { invalidateLibrary } from "../../api/queries";
import { basename, dirname, formatBytes, plural } from "../../lib/format";
import { useUI } from "../../state/store";
import { Button, Dialog, EmptyState, Loading, ProgressBar, toast, Truncate } from "../../ui";
import "./organize.css";

type Phase = "loading" | "preview" | "applying" | "done" | "undoing" | "undone" | "error";

export function OrganizeSheet() {
  const sheet = useUI((s) => s.sheet);
  const openSheet = useUI((s) => s.openSheet);
  const open = sheet === "organize";
  const [phase, setPhase] = useState<Phase>("loading");
  const [plan, setPlan] = useState<PlanPreview | null>(null);
  const [error, setError] = useState<string>("");
  const [progress, setProgress] = useState<PlanProgress | null>(null);
  const [result, setResult] = useState<HistoryEntry | null>(null);

  useEffect(() => {
    if (!open) return;
    let alive = true;
    setPhase("loading");
    setPlan(null);
    setResult(null);
    setProgress(null);
    api
      .planBuild()
      .then((p) => alive && (setPlan(p), setPhase("preview")))
      .catch((e) => alive && (setError(String(e)), setPhase("error")));
    return () => {
      alive = false;
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    let un: (() => void) | undefined;
    let dead = false;
    api.onPlanProgress((p) => setProgress(p)).then((u) => (dead ? u() : (un = u))).catch(() => undefined);
    return () => {
      dead = true;
      un?.();
    };
  }, [open]);

  async function apply() {
    if (!plan) return;
    setPhase("applying");
    setProgress({ planId: plan.id, done: 0, total: plan.moves.length, current: null, phase: "applying" });
    try {
      const entry = await api.planApply(plan.id);
      setResult(entry);
      setPhase("done");
      invalidateLibrary();
    } catch (e) {
      setError(String(e));
      setPhase("error");
      invalidateLibrary();
    }
  }

  async function undo() {
    if (!result) return;
    setPhase("undoing");
    setProgress({ planId: result.id, done: 0, total: result.moves, current: null, phase: "undoing" });
    try {
      await api.planUndo(result.id);
      setPhase("undone");
      invalidateLibrary();
    } catch (e) {
      toast({ tone: "error", title: "Couldn't undo", description: String(e) });
      setPhase("done");
    }
  }

  const busy = phase === "applying" || phase === "undoing";
  const close = () => openSheet(null);
  const moves = plan?.moves.length ?? 0;

  const title =
    phase === "done" ? "All organized" : phase === "undone" ? "Changes undone" : phase === "applying" ? "Organizing…" : phase === "undoing" ? "Undoing…" : "Organize files";

  let footer: React.ReactNode = null;
  if (phase === "preview" && moves > 0)
    footer = (
      <>
        <span className="org__foot-note">Nothing is overwritten. You can undo this later.</span>
        <div className="spacer" />
        <Button variant="secondary" onClick={close}>Cancel</Button>
        <Button variant="primary" size="lg" onClick={apply}>
          Organize {plural(moves, "file")}
        </Button>
      </>
    );
  else if (phase === "done")
    footer = (
      <>
        <Button variant="secondary" icon={<Undo2 size={15} />} onClick={undo}>Undo</Button>
        <div className="spacer" />
        <Button variant="primary" onClick={close} autoFocus>Done</Button>
      </>
    );
  else if (phase === "undone" || phase === "error" || (phase === "preview" && moves === 0))
    footer = <Button variant="primary" onClick={close}>Close</Button>;

  return (
    <Dialog open={open} onOpenChange={(o) => openSheet(o ? "organize" : null)} title={title} size="lg" locked={busy} footer={footer} className="org-dialog">
      {phase === "loading" && <Loading label="Working out where everything goes…" />}
      {phase === "error" && (
        <EmptyState compact icon={<TriangleAlert size={26} />} title="Something went wrong">
          {error}
        </EmptyState>
      )}
      {phase === "preview" && plan && (moves === 0 && plan.collisions.length === 0 ? (
        <EmptyState compact icon={<FolderCheck size={26} />} title="Everything is already in place">
          When you accept suggestions in Needs review, the files will be ready to move here.
        </EmptyState>
      ) : (
        <Preview plan={plan} />
      ))}
      {busy && progress && (
        <div className="org__progress">
          <ProgressBar value={progress.done} max={progress.total || 1} label="Progress" />
          <p>
            {phase === "applying" ? "Moving" : "Putting back"} {progress.done.toLocaleString()} of {progress.total.toLocaleString()} files…
          </p>
          {progress.current && <Truncate className="org__current mono">{progress.current}</Truncate>}
        </div>
      )}
      {phase === "done" && result && (
        <div className="org__result">
          <CheckCircle2 size={44} className="org__result-icon" />
          <h3>{plural(result.moves, "file")} organized</h3>
          <p className="muted">
            Moved into {plural(result.folders, "folder")}. You can undo this any time from History.
          </p>
        </div>
      )}
      {phase === "undone" && (
        <div className="org__result">
          <Undo2 size={40} className="org__result-icon org__result-icon--muted" />
          <h3>Everything is back where it was</h3>
          <p className="muted">Your files were moved back to their original folders.</p>
        </div>
      )}
    </Dialog>
  );
}

function Preview({ plan }: { plan: PlanPreview }) {
  const groups = useMemo(() => {
    const m = new Map<string, PlanPreview["moves"]>();
    for (const mv of plan.moves) {
      const d = dirname(mv.to);
      if (!m.has(d)) m.set(d, []);
      m.get(d)!.push(mv);
    }
    return [...m.entries()];
  }, [plan]);
  const [open, setOpen] = useState<Record<string, boolean>>(() => (groups.length <= 3 ? Object.fromEntries(groups.map(([g]) => [g, true])) : {}));
  const bytes = plan.moves.reduce((a, m) => a + m.size, 0);

  return (
    <div className="org">
      <div className="org__summary">
        <div className="org__big">
          Move <strong>{plural(plan.moves.length, "file")}</strong> into <strong>{plural(groups.length, "folder")}</strong>
        </div>
        <p className="muted">
          {plan.newFolders > 0 && `${plural(plan.newFolders, "new folder")} will be created. `}
          {formatBytes(bytes)} in total.
        </p>
      </div>

      {plan.collisions.length > 0 && (
        <div className="org__warn" role="note">
          <TriangleAlert size={16} />
          <div>
            <strong>{plural(plan.collisions.reduce((a, c) => a + c.sources.length, 0), "file")} will stay where they are</strong>
            <p>
              {plan.collisions.length === 1 ? "Two files" : "Some files"} would end up with the same name in the same folder, and Archivist never overwrites anything.
              Rename or remove one of them, then organize again.
            </p>
            <ul role="list">
              {plan.collisions.map((c) => (
                <li key={c.target}>
                  <Truncate className="mono">{c.target}</Truncate>
                  <span className="muted"> ← {c.sources.map(basename).join(", ")}</span>
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}

      <ul role="list" className="org__groups">
        {groups.map(([dir, list]) => {
          const isOpen = !!open[dir];
          return (
            <li key={dir} className="org__group">
              <button type="button" className="org__group-head" aria-expanded={isOpen} onClick={() => setOpen((o) => ({ ...o, [dir]: !isOpen }))}>
                <ChevronRight size={14} className="org__chev" />
                <Folder size={15} className="org__folder" />
                <Truncate className="org__dir">{dir.split("/").join(" / ")}</Truncate>
                <span className="org__n">{list.length}</span>
              </button>
              {isOpen && (
                <ul role="list" className="org__moves">
                  {list.map((m) => (
                    <li key={m.hash + m.from} className="org__move">
                      <Truncate className="org__from">{m.from}</Truncate>
                      <ArrowRight size={13} className="org__arrow" aria-label="moves to" />
                      <Truncate className="org__to">{basename(m.to)}</Truncate>
                    </li>
                  ))}
                </ul>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
