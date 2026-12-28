import { ArrowRight, Eraser, CheckCircle2, ChevronRight, CircleSlash, Copy, Folder, FolderCheck, FolderPlus, PauseCircle, TriangleAlert, Undo2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, type FilingResult, type PlanPreview, type PlanProgress } from "../../api";
import { invalidateLibrary } from "../../api/queries";
import { isCurrent } from "../../api/session";
import { basename, formatBytes, plural, showPath } from "../../lib/format";
import { useBusy, useUI } from "../../state/store";
import { Button, Dialog, EmptyState, Loading, ProgressBar, toast, Truncate } from "../../ui";
import "./organize.css";
import { adoptingIfNeeded, isNotAdopted } from "../../state/adopt";
import { outcomeOf } from "./outcome";
import { pendingText } from "./PendingPrompt";

type Phase = "loading" | "preview" | "working" | "done" | "stopped" | "undone" | "error";
type Work = "applying" | "undoing" | "resuming" | "rolling-back";

const WORK_TEXT: Record<Work, { title: string; verb: string }> = {
  applying: { title: "Organizing…", verb: "Moving" },
  undoing: { title: "Undoing…", verb: "Putting back" },
  resuming: { title: "Finishing…", verb: "Moving" },
  "rolling-back": { title: "Putting things back…", verb: "Putting back" },
};

/** Preview → organize → (undo), with progress, cancel and recovery (F5). */
export function OrganizeSheet() {
  const sheet = useUI((s) => s.sheet);
  const openSheet = useUI((s) => s.openSheet);
  const lockSheet = useUI((s) => s.lockSheet);
  const scanning = useBusy();
  const open = sheet === "organize";
  const [phase, setPhase] = useState<Phase>("loading");
  const [work, setWork] = useState<Work>("applying");
  const [plan, setPlan] = useState<PlanPreview | null>(null);
  const [excluded, setExcluded] = useState<Set<string>>(new Set());
  const [error, setError] = useState("");
  const [progress, setProgress] = useState<PlanProgress | null>(null);
  const [result, setResult] = useState<FilingResult | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [stopping, setStopping] = useState(false);
  const running = useRef(false);
  /** How many folders were left behind that can be cleaned up. */
  const [leftBehind, setLeftBehind] = useState(0);

  useEffect(() => {
    setLeftBehind(0);
    if (!open || phase !== "done" || result?.entry.catalogOnly !== false) return;
    let alive = true;
    // Only an offer: a failure says nothing.
    api
      .leftoversFind()
      .then((l) => alive && setLeftBehind(l.folders.length))
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [open, phase, result]);

  useEffect(() => {
    if (!open) return;
    let alive = true;
    setPhase("loading");
    setPlan(null);
    setExcluded(new Set());
    setResult(null);
    setProgress(null);
    api
      .planBuild()
      .then((p) => alive && (setPlan(p), setPhase("preview")))
      .catch((e) => alive && (setError(String(e)), setPhase("error")));
    return () => {
      alive = false;
    };
  }, [open, attempt]);

  useEffect(() => {
    if (!open) return;
    let un: (() => void) | undefined;
    let dead = false;
    api
      .onPlanProgress((p) => {
        if (isCurrent(p) && !["done", "cancelled", "error"].includes(p.phase)) setProgress(p);
      })
      .then((u) => (dead ? u() : (un = u)))
      .catch(() => undefined);
    return () => {
      dead = true;
      un?.();
    };
  }, [open]);

  const busy = phase === "working";
  // Nothing may replace or close the sheet while files move (Settings, menus, Escape).
  useEffect(() => {
    lockSheet(busy);
    return () => lockSheet(false);
  }, [busy, lockSheet]);

  async function run(kind: Work, total: number, id: string, call: () => Promise<FilingResult>) {
    if (running.current) return;
    running.current = true;
    setWork(kind);
    setStopping(false);
    setPhase("working");
    setProgress({ planId: id, done: 0, total, current: null, phase: kind });
    try {
      const r = await call();
      setResult(r);
      // What the journal says happened, not which button was pressed (F11).
      const outcome = outcomeOf(r);
      setPhase(outcome === "stopped" ? "stopped" : outcome === "undone" ? "undone" : "done");
    } catch (e) {
      // "Not now" to finishing a run another computer started: back to where it stopped.
      if (isNotAdopted(e) && result) {
        setPhase("stopped");
        return;
      }
      setError(String(e));
      setPhase("error");
    } finally {
      running.current = false;
      void invalidateLibrary();
    }
  }

  const included = useMemo(() => plan?.groups.flatMap((g) => g.moves).filter((m) => !excluded.has(m.itemUid)) ?? [], [plan, excluded]);
  const apply = () => plan && run("applying", included.length, plan.id, () => api.planApply(plan.id, [...excluded]));
  const undo = () => result && run("undoing", result.moved, result.entry.id, () => api.planUndo(result.entry.id));
  const resume = () => result && run("resuming", 0, result.entry.id, () => adoptingIfNeeded(result.entry.id, () => api.journalResume(result.entry.id)));
  const rollback = () =>
    result && run("rolling-back", result.moved, result.entry.id, () => adoptingIfNeeded(result.entry.id, () => api.journalRollback(result.entry.id)));
  const close = () => openSheet(null);
  // A stopped run is an organize or an undo; the labels say what each button does to the files.
  const stoppedText = result ? pendingText(result.entry) : null;
  const stoppedUndo = result?.entry.interrupted === "undo";

  const catalogOnly = plan?.mode === "catalog-only";
  const nothing = !!plan && plan.ready === 0 && plan.moveCount === 0;
  const readyItems = plan ? Math.max(0, plan.ready - excluded.size) : 0;

  const title =
    phase === "working"
      ? WORK_TEXT[work].title
      : phase === "done"
        ? "All organized"
        : phase === "stopped"
          ? stoppedUndo
            ? "Undo stopped"
            : "Organizing stopped"
          : phase === "undone"
            ? "Changes undone"
            : "Organize files";

  let footer: ReactNode = null;
  if (phase === "preview" && plan && !nothing)
    footer = (
      <>
        <span className="org__foot-note">{catalogOnly ? "Files stay where they are." : "Nothing is overwritten. You can undo this later."}</span>
        <div className="spacer" />
        <Button variant="secondary" onClick={close}>
          Cancel
        </Button>
        <Button variant="primary" size="lg" onClick={apply} disabled={catalogOnly ? readyItems === 0 : included.length === 0 && readyItems === 0}>
          {catalogOnly || included.length === 0 ? `Organize ${plural(readyItems, "item")}` : `Organize ${plural(included.length, "file")}`}
        </Button>
      </>
    );
  else if (phase === "working")
    footer = (
      <>
        <span className="org__foot-note">Stopping is safe: you can finish or put things back afterwards.</span>
        <div className="spacer" />
        <Button
          variant="secondary"
          disabled={stopping}
          onClick={() => {
            setStopping(true);
            api.planCancel().catch((e) => {
              setStopping(false);
              toast({ tone: "error", title: "Couldn’t stop", description: String(e) });
            });
          }}
        >
          {stopping ? "Stopping…" : "Stop"}
        </Button>
      </>
    );
  else if (phase === "done")
    footer = (
      <>
        {result && result.entry.status !== "undone" && (
          <Button variant="secondary" icon={<Undo2 size={15} />} onClick={undo}>
            Undo
          </Button>
        )}
        <div className="spacer" />
        <Button variant="primary" onClick={close} autoFocus>
          Done
        </Button>
      </>
    );
  else if (phase === "stopped")
    footer = (
      <>
        <Button variant="secondary" icon={stoppedUndo ? undefined : <Undo2 size={15} />} onClick={rollback}>
          {stoppedText?.rollback ?? "Put everything back"}
        </Button>
        <div className="spacer" />
        <Button variant="secondary" onClick={close}>
          Decide later
        </Button>
        <Button variant="primary" onClick={resume} autoFocus>
          {stoppedText?.resume ?? "Finish organizing"}
        </Button>
      </>
    );
  else if (phase === "error")
    footer = (
      <>
        <Button variant="secondary" onClick={close}>
          Close
        </Button>
        <div className="spacer" />
        <Button variant="primary" onClick={() => setAttempt((a) => a + 1)} disabled={scanning}>
          Try again
        </Button>
      </>
    );
  else if (phase === "undone" || (phase === "preview" && nothing))
    footer = (
      <Button variant="primary" onClick={close}>
        Close
      </Button>
    );

  return (
    <Dialog open={open} onOpenChange={(o) => openSheet(o ? "organize" : null)} title={title} size="lg" locked={busy} footer={footer} className="org-dialog">
      {phase === "loading" && <Loading label="Working out where everything goes…" />}
      {phase === "error" && (
        <EmptyState compact icon={<TriangleAlert size={26} />} title="Organizing didn’t work this time">
          {error}
        </EmptyState>
      )}
      {phase === "preview" &&
        plan &&
        (nothing ? (
          <>
            <EmptyState compact icon={<FolderCheck size={26} />} title="Everything is already in place">
              When you accept suggestions in Needs review, the files will be ready to move here.
            </EmptyState>
            <Leftovers plan={plan} />
          </>
        ) : (
          <Preview plan={plan} excluded={excluded} setExcluded={setExcluded} />
        ))}
      {phase === "working" && progress && (
        <div className="org__progress">
          <ProgressBar value={progress.total ? progress.done : undefined} max={progress.total || 1} label="Progress" />
          <p>
            {WORK_TEXT[work].verb}
            {progress.total ? ` ${progress.done.toLocaleString()} of ${plural(progress.total, "file")}…` : " files…"}
          </p>
          {progress.current && <Truncate className="org__current mono">{progress.current}</Truncate>}
        </div>
      )}
      {phase === "done" && result && (
        <div className="org__result">
          <CheckCircle2 size={44} className="org__result-icon" />
          <h3>{result.entry.catalogOnly ? `${plural(result.entry.items, "item")} organized` : `${plural(result.entry.moves, "file")} organized`}</h3>
          <p className="muted">{result.entry.summary}. You can undo this any time from History.</p>
          <Failed result={result} />
          {leftBehind > 0 && (
            <Button variant="secondary" icon={<Eraser size={15} />} onClick={() => openSheet("leftovers")}>
              Clean up {plural(leftBehind, "left-behind folder")}…
            </Button>
          )}
        </div>
      )}
      {phase === "stopped" && result && (
        <div className="org__result">
          <PauseCircle size={44} className="org__result-icon org__result-icon--muted" />
          <h3>Stopped part-way</h3>
          <p className="muted">{stoppedUndo ? undoStoppedText(result.restored) : organizeStoppedText(result.moved)}</p>
        </div>
      )}
      {phase === "undone" && (
        <div className="org__result">
          <Undo2 size={40} className="org__result-icon org__result-icon--muted" />
          <h3>Everything is back where it was</h3>
          <p className="muted">Your files were moved back to their original folders.</p>
          {result && <Failed result={result} />}
        </div>
      )}
    </Dialog>
  );
}

function organizeStoppedText(moved: number) {
  const sofar = moved > 0 ? `${plural(moved, "file")} ${moved === 1 ? "was" : "were"} moved so far.` : "No files were moved yet.";
  return `${sofar} Finish the rest now, or put everything back where it was.`;
}

function undoStoppedText(restored: number) {
  const sofar = restored > 0 ? `${plural(restored, "file")} ${restored === 1 ? "was" : "were"} put back so far.` : "No files were put back yet.";
  return `${sofar} Finish putting them back, or keep them organized.`;
}

function Failed({ result }: { result: FilingResult }) {
  if (!result.failed.length) return null;
  return (
    <div className="org__warn org__warn--left" role="note">
      <TriangleAlert size={16} />
      <div>
        <strong>{plural(result.failed.length, "file")} couldn’t be moved</strong>
        <p>They stayed where they were. Close any app that has them open, then organize again.</p>
        <ul role="list">
          {result.failed.slice(0, 8).map((f) => (
            <li key={f.path}>
              <Truncate className="mono">{showPath(f.path)}</Truncate>
              <span className="muted"> · {f.message}</span>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

function Preview({ plan, excluded, setExcluded }: { plan: PlanPreview; excluded: Set<string>; setExcluded: (s: Set<string>) => void }) {
  const groups = plan.groups;
  const [open, setOpen] = useState<Record<string, boolean>>(() => (groups.length <= 3 ? Object.fromEntries(groups.map((g) => [g.folder, true])) : {}));
  const catalogOnly = plan.mode === "catalog-only";
  // The heading follows the checkboxes: what is still ticked, into how many folders.
  const chosen = useMemo(() => {
    if (!excluded.size) return { files: plan.moveCount, folders: groups.length, newFolders: plan.newFolders, bytes: plan.bytes };
    const kept = groups.map((g) => ({ g, moves: g.moves.filter((m) => !excluded.has(m.itemUid)) })).filter((x) => x.moves.length > 0);
    return {
      files: kept.reduce((n, x) => n + x.moves.length, 0),
      folders: kept.length,
      newFolders: kept.filter((x) => x.g.new).length,
      bytes: kept.reduce((n, x) => n + x.moves.reduce((b, m) => b + m.size, 0), 0),
    };
  }, [plan, groups, excluded]);
  const toggle = (uid: string) => {
    const next = new Set(excluded);
    if (next.has(uid)) next.delete(uid);
    else next.add(uid);
    setExcluded(next);
  };

  return (
    <div className="org">
      <div className="org__summary">
        {catalogOnly ? (
          <>
            <div className="org__big">
              Sort <strong>{plural(plan.ready, "item")}</strong> inside Archivist
            </div>
            <p className="muted">Files stay where they are on disk; only Archivist’s folders change.</p>
          </>
        ) : (
          <>
            <div className="org__big">
              Move <strong>{plural(chosen.files, "file")}</strong> into <strong>{plural(chosen.folders, "folder")}</strong>
            </div>
            <p className="muted">
              {chosen.newFolders > 0 && `${plural(chosen.newFolders, "new folder")} will be created. `}
              {chosen.bytes > 0 && `${formatBytes(chosen.bytes)} in total.`}
              {excluded.size > 0 && ` ${plural(excluded.size, "item")} left out this time.`}
            </p>
          </>
        )}
      </div>

      {plan.collisions.length > 0 && (
        <div className="org__warn" role="note">
          <TriangleAlert size={16} />
          <div>
            <strong>{plural(plan.collisions.reduce((a, c) => a + c.titles.length, 0), "item")} will stay where they are</strong>
            <p>Their new names would clash, and Archivist never overwrites anything. Everything else is organized as usual.</p>
            <details className="org__warn-details">
              <summary>Show which</summary>
              <ul role="list">
              {plan.collisions.map((c) => (
                <li key={c.target}>
                  <Truncate className="mono">{c.target}</Truncate>
                  <span className="muted">
                    {" "}
                    · {c.titles.join(", ")} · {c.reason}
                  </span>
                </li>
              ))}
              </ul>
            </details>
          </div>
        </div>
      )}

      {!catalogOnly && groups.length > 0 && (
        <ul role="list" className="org__groups">
          {groups.map((g) => {
            const isOpen = !!open[g.folder];
            const label = g.folder ? showPath(g.folder).split("/").join(" / ") : "Library folder";
            return (
              <li key={g.folder} className="org__group">
                <button type="button" className="org__group-head" aria-expanded={isOpen} onClick={() => setOpen((o) => ({ ...o, [g.folder]: !isOpen }))}>
                  <ChevronRight size={14} className="org__chev" />
                  {g.new ? <FolderPlus size={15} className="org__folder" aria-label="New folder" /> : <Folder size={15} className="org__folder" />}
                  <Truncate className="org__dir">{label}</Truncate>
                  <span className="org__n">{g.moves.filter((m) => !excluded.has(m.itemUid)).length}</span>
                </button>
                {isOpen && (
                  <ul role="list" className="org__moves">
                    {g.moves.map((m) => {
                      const skip = excluded.has(m.itemUid);
                      return (
                        <li key={m.from} className={["org__move", skip && "is-skipped"].filter(Boolean).join(" ")}>
                          <input
                            type="checkbox"
                            className="org__check"
                            checked={!skip}
                            onChange={() => toggle(m.itemUid)}
                            aria-label={skip ? `Include ${m.title}` : `Leave ${m.title} where it is this time`}
                            title={skip ? "Include" : "Leave out this time"}
                          />
                          <Truncate className="org__from">{showPath(m.from)}</Truncate>
                          <ArrowRight size={13} className="org__arrow" aria-label="moves to" />
                          <Truncate className="org__to">{basename(m.to)}</Truncate>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </li>
            );
          })}
        </ul>
      )}

      <Leftovers plan={plan} />
    </div>
  );
}

/** Files that stay where they are: extra copies (D4) and items that can't be filed yet. */
function Leftovers({ plan }: { plan: PlanPreview }) {
  if (!plan.duplicates.length && !plan.skipped.length) return null;
  return (
    <div className="org__left">
      {plan.duplicates.length > 0 && (
        <details className="org__left-block">
          <summary>
            <Copy size={14} aria-hidden /> {plural(plan.duplicates.length, "extra copy", "extra copies")} will stay where {plan.duplicates.length === 1 ? "it is" : "they are"}
          </summary>
          <p className="muted">Archivist organizes one copy of each file. Other copies of the same file are left alone; you’ll find them under Duplicates.</p>
          <ul role="list">
            {plan.duplicates.map((d) => (
              <li key={d.path ?? d.itemUid}>
                <Truncate className="mono">{showPath(d.path ?? "")}</Truncate>
                <span className="muted"> · copy of {d.title}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
      {plan.skipped.length > 0 && (
        <details className="org__left-block">
          <summary>
            <CircleSlash size={14} aria-hidden /> {plural(plan.skipped.length, "item")} can’t be organized yet
          </summary>
          <ul role="list">
            {plan.skipped.map((s, i) => (
              <li key={`${s.itemUid}-${i}`}>
                <Truncate>{s.title}</Truncate>
                <span className="muted"> · {s.reason}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
