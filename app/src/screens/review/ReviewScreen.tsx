import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowLeft, Check, CheckCheck, ChevronDown, ChevronRight, Cloud, Inbox, ListChecks, PartyPopper, Pencil, SkipForward, Sparkles, TriangleAlert, Wand2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactElement } from "react";
import type { ItemProposal } from "../../api";
import { keys, useAccept, useAcceptAll, useAssignPath, useProposals, useReject, useStats, useTree, useUnplace } from "../../api/queries";
import { useQueryClient } from "@tanstack/react-query";
import type { Proposals } from "../../api";
import { clueStrength, clueText, confidenceLabel, coverSeed, HIGH_CONFIDENCE, levelLabel, plural } from "../../lib/format";
import { BUSY_HINT, useBusy, useUI } from "../../state/store";
import { Badge, Button, Count, Cover, EmptyState, IconButton, Loading, ProgressBar, Segmented, toast, Toolbar, Tooltip, Truncate } from "../../ui";
import { ScanBanner, scanLabel } from "../library/ScanBanner";
import { AskLookupsButton } from "../library/AskLookups";
import { isForControl } from "../../lib/keys";
import { HierarchyPicker, type Pick } from "./HierarchyPicker";
import { useOptimisticHide } from "./optimistic";
import { NewTags } from "./NewTags";
import { LateFiles } from "./LateFiles";
import { groupProposals, reviewSummary, type ReviewGroup } from "./summary";
import "./review.css";

type Tab = "items" | "tags" | "files";

/** Where an item has no place yet but its deepest level is known ("The Invisibles", a series): what is missing above it. */
export function missingAbove(p: ItemProposal, levels: string[]): { type: string; name: string; missing: string } | null {
  if (p.suggestion.length > 0 || levels.length < 2) return null;
  const leaf = levels[levels.length - 1];
  const clue = p.signals.find((s) => s.key === leaf && s.value.trim());
  return clue ? { type: leaf, name: clue.value.trim(), missing: levels[levels.length - 2] } : null;
}

const placeKey = (names: string[]) => names.map((n) => n.toLowerCase()).join("\u0000");

/** Wraps a control that is disabled while Archivist is busy, explaining why. */
function BusyTip({ busy, children }: { busy: boolean; children: ReactElement }) {
  if (!busy) return children;
  return (
    <Tooltip content={BUSY_HINT}>
      <span className="busy-tip" tabIndex={0}>
        {children}
      </span>
    </Tooltip>
  );
}

export function ReviewScreen() {
  const proposals = useProposals();
  const accept = useAccept();
  const acceptAll = useAcceptAll();
  const reject = useReject();
  const assignPath = useAssignPath();
  const unplace = useUnplace();
  const qc = useQueryClient();
  const root = useUI((s) => s.library?.root ?? "");
  const tree = useTree();
  const levels = useMemo(() => tree.data?.types.filter((t) => t.hierarchical).map((t) => t.id) ?? [], [tree.data]);
  /** After a placement: the card to show next (an item that now has the same place), once. */
  const [follow, setFollow] = useState<{ id: number } | null>(null);
  const busy = useBusy();
  const scan = useUI((s) => s.scan);
  const [tab, setTab] = useState<Tab>("items");
  // Episodes are checked show by show, everything else one by one until the user says otherwise.
  const tv = useUI((s) => s.library?.kind === "tv");
  const [chosenMode, setMode] = useState<"cards" | "list" | null>(null);
  const mode = chosenMode ?? (tv ? "list" : "cards");
  const { hidden: handled, run, unhide } = useOptimisticHide();
  const [heroDismissed, setHeroDismissed] = useState(false);
  const [pickerFor, setPickerFor] = useState<ItemProposal | null>(null);

  const items = useMemo(() => (proposals.data?.items ?? []).filter((p) => !handled.has(p.id)), [proposals.data, handled]);
  const askable = useMemo(() => items.filter((p) => !p.item.onlineOnly), [items]);
  const nodes = proposals.data?.nodes ?? [];
  const lateFiles = proposals.data?.attachments ?? [];
  // "Sure" is the core's verdict (complete and confident), never the score alone.
  const organize = useUI((s) => s.library?.organize ?? false);
  const summary = useMemo(() => reviewSummary(items, organize), [items, organize]);
  const sure = summary.sure;
  const showHero = !heroDismissed && sure.length > 0 && mode === "cards";

  // Auto-switch to the tags tab if only tags are pending.
  useEffect(() => {
    if (proposals.isSuccess && items.length === 0 && nodes.length > 0 && tab === "items" && handled.size === 0) setTab("tags");
  }, [proposals.isSuccess, items.length, nodes.length, tab, handled.size]);

  const failed = (e: unknown) => toast({ tone: "error", title: "Couldn't save that", description: String(e) });

  /**
   * After placing items under `names`, show next an item that now has the same suggested place
   * (its sibling, suggested again by the core) so the series can be checked in one go.
   */
  function followPlace(names: string[], done: number[]) {
    const fresh = qc.getQueryData<Proposals>(keys.proposals(root));
    const key = placeKey(names);
    const next = fresh?.items.find((x) => !done.includes(x.id) && x.suggestion.length > 0 && placeKey(x.suggestion.map((n) => n.name)) === key);
    if (next) setFollow({ id: next.id });
  }

  function doAccept(ps: ItemProposal[]) {
    if (busy) return toast({ title: BUSY_HINT });
    const ids = ps.map((p) => p.id);
    void run(ids, () => accept.mutateAsync({ ids }), failed).then((n) => {
      if (n !== undefined && ps.length === 1) followPlace(ps[0].suggestion.map((x) => x.name), ids);
    });
  }

  /** "Change": an existing place, or a new one by path. Nothing moves on disk until Organize. */
  function doPick(p: ItemProposal, pick: Pick) {
    if (busy) return toast({ title: BUSY_HINT });
    const call =
      pick.kind === "node"
        ? () => accept.mutateAsync({ ids: [p.id], place: pick.place, teach: pick.teach })
        : () => assignPath.mutateAsync({ uid: p.item.uid, names: pick.path, teach: pick.teach }).then(() => 1);
    void run([p.id], call, failed).then((r) => {
      if (r === undefined) return;
      followPlace(pick.path, [p.id]);
      toast({
        tone: "success",
        title: `Placed in ${pick.path.join(" › ")}`,
        description: organize ? "Files move when you organize." : undefined,
        action: {
          label: "Undo",
          onClick: () =>
            unplace
              .mutateAsync([p.item.uid])
              .then(() => {
                unhide([p.id]);
                setFollow({ id: p.id });
              })
              .catch((e) => toast({ tone: "error", title: "Couldn't undo that", description: String(e) })),
        },
      });
    });
  }

  function doAcceptSure() {
    if (busy) return toast({ title: BUSY_HINT });
    const ids = sure.map((p) => p.id);
    setHeroDismissed(true);
    void run(ids, () => acceptAll.mutateAsync(HIGH_CONFIDENCE), failed).then((n) => accepted(sure, n, items.length > ids.length ? "The rest is next." : undefined));
  }

  /** Everything suggested for one show or series. */
  function doAcceptGroup(g: ReviewGroup) {
    if (busy) return toast({ title: BUSY_HINT });
    const ids = g.items.map((p) => p.id);
    void run(ids, () => accept.mutateAsync({ ids }), failed).then((n) => accepted(g.items, n, `Placed in ${g.name}`));
  }

  function accepted(ps: ItemProposal[], n: number | undefined, description?: string) {
    if (n === undefined) return;
    toast({
      tone: "success",
      title: `Accepted ${plural(n, "item")}`,
      description,
      // Nothing has moved yet: the placements can be taken back (F14).
      action: {
        label: "Undo",
        onClick: () =>
          unplace
            .mutateAsync(ps.map((p) => p.item.uid))
            .then(() => unhide(ps.map((p) => p.id)))
            .catch((e) => toast({ tone: "error", title: "Couldn't undo all of that", description: String(e) })),
      },
    });
  }

  function doLeave(p: ItemProposal) {
    if (busy) return toast({ title: BUSY_HINT });
    void run([p.id], () => reject.mutateAsync([p.id]), failed).then((n) => {
      if (n !== undefined) toast({ title: `Left “${p.item.title}” unsorted`, description: "You can place it later from Unsorted." });
    });
  }

  return (
    <>
      <Toolbar>
        <div className="toolbar__title review__title">
          <h1>Needs review</h1>
        </div>
        <div className="review__tabs" role="tablist" aria-label="Review">
          <button type="button" role="tab" aria-selected={tab === "items"} className={["tab", tab === "items" && "is-active"].filter(Boolean).join(" ")} onClick={() => setTab("items")}>
            Items <Count value={items.length} tone={tab === "items" ? "primary" : "neutral"} />
          </button>
          {(nodes.length > 0 || tab === "tags") && (
            <button type="button" role="tab" aria-selected={tab === "tags"} className={["tab", tab === "tags" && "is-active"].filter(Boolean).join(" ")} onClick={() => setTab("tags")}>
              New names <Count value={nodes.length} tone={tab === "tags" ? "primary" : "neutral"} />
            </button>
          )}
          {(lateFiles.length > 0 || tab === "files") && (
            <button type="button" role="tab" aria-selected={tab === "files"} className={["tab", tab === "files" && "is-active"].filter(Boolean).join(" ")} onClick={() => setTab("files")}>
              Added files <Count value={lateFiles.length} tone={tab === "files" ? "primary" : "neutral"} />
            </button>
          )}
        </div>
        <div className="spacer" />
        {tab === "items" && items.length > 0 && (
          <>
            {/* Online-only files were never read: look-ups have nothing to go on. */}
            {askable.length > 0 && <AskLookupsButton scope={{ kind: "items", uids: askable.map((p) => p.item.uid) }} count={askable.length} />}
            <Segmented
              label="Review style"
              value={mode}
              onChange={setMode}
              options={[
                { value: "cards", label: "One by one" },
                { value: "list", label: "List" },
              ]}
            />
            {!showHero && sure.length > 0 && (
              <BusyTip busy={busy}>
                <Tooltip content={busy ? null : "Accept every suggestion Archivist is sure about"}>
                  <Button variant="secondary" icon={<CheckCheck size={15} />} disabled={busy} onClick={doAcceptSure}>
                    <span className="wide-only">Accept all sure ones ({sure.length})</span>
                    <span className="narrow-only">Accept {sure.length} sure</span>
                  </Button>
                </Tooltip>
              </BusyTip>
            )}
          </>
        )}
      </Toolbar>
      <ScanBanner />
      <div className="review__body">
        {proposals.isLoading ? (
          <Loading label="Gathering suggestions…" />
        ) : proposals.isError ? (
          <EmptyState icon={<TriangleAlert size={26} />} title="Couldn't load suggestions" action={<Button onClick={() => proposals.refetch()}>Try again</Button>}>
            {String(proposals.error)}
          </EmptyState>
        ) : tab === "tags" ? (
          <NewTags nodes={nodes} />
        ) : tab === "files" ? (
          <LateFiles files={lateFiles} />
        ) : items.length === 0 ? (
          busy && scan ? <Loading label={scanLabel(scan)} /> : <AllCaughtUp newNames={nodes.length} onShowNames={() => setTab("tags")} />
        ) : showHero ? (
          <BulkHero summary={summary} busy={busy} onAccept={doAcceptSure} onReviewAll={() => setHeroDismissed(true)} />
        ) : mode === "cards" ? (
          <CardFlow
            items={items}
            total={items.length + handled.size}
            done={handled.size}
            busy={busy}
            onAccept={(p) => doAccept([p])}
            onChange={setPickerFor}
            onLeave={doLeave}
            pickerOpen={!!pickerFor}
            follow={follow}
            levels={levels}
          />
        ) : (
          <ReviewList items={items} busy={busy} levels={levels} onAccept={(p) => doAccept([p])} onAcceptGroup={doAcceptGroup} onChange={setPickerFor} />
        )}
      </div>
      <HierarchyPicker
        open={!!pickerFor}
        onOpenChange={(o) => !o && setPickerFor(null)}
        current={pickerFor?.suggestion ?? []}
        teach={pickerFor?.teach}
        title={pickerFor ? `Where does “${pickerFor.item.title}” belong?` : undefined}
        below={pickerFor ? (missingAbove(pickerFor, levels) ?? undefined) : undefined}
        onPick={(pick) => {
          if (pickerFor) doPick(pickerFor, pick);
          setPickerFor(null);
        }}
      />
    </>
  );
}

/** "Archivist sorted 340 items. 312 look right — accept them?" */
function BulkHero({ summary, busy, onAccept, onReviewAll }: { summary: ReturnType<typeof reviewSummary>; busy: boolean; onAccept: () => void; onReviewAll: () => void }) {
  const { sure } = summary;
  const acceptRef = useRef<HTMLButtonElement>(null);
  const examples = useMemo(() => {
    // A few different places, so the user sees the shape of what will happen.
    const seen = new Set<string>();
    const out: ItemProposal[] = [];
    for (const p of sure) {
      const key = p.suggestion.map((n) => n.id).join("/");
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(p);
      if (out.length === 4) break;
    }
    return out;
  }, [sure]);

  useEffect(() => {
    acceptRef.current?.focus({ preventScroll: true });
    const onKey = (e: KeyboardEvent) => {
      // Never through a menu, button or dialog (F1): Enter there means that control.
      if (e.key !== "Enter" || isForControl(e) || useUI.getState().sheet || document.querySelector("[role=dialog]")) return;
      e.preventDefault();
      onAccept();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onAccept]);

  return (
    <div className="hero">
      <div className="hero__card card">
        <div className="hero__icon" aria-hidden><Sparkles size={22} /></div>
        <h2 className="hero__title">{summary.title}</h2>
        <p className="hero__text">{summary.text}</p>
        <ul className="hero__examples" role="list" aria-label="For example">
          {examples.map((p) => (
            <li key={p.id}>
              <Truncate className="hero__ex-title">{p.item.title}</Truncate>
              <ChevronRight size={13} className="hero__ex-arrow" aria-hidden />
              <Breadcrumb path={p.suggestion} />
            </li>
          ))}
          {sure.length > examples.length && <li className="hero__more">and {plural(sure.length - examples.length, "more item")}</li>}
        </ul>
        <div className="hero__actions">
          <Button variant="ghost" icon={<ListChecks size={15} />} onClick={onReviewAll}>
            Check them one by one
          </Button>
          <BusyTip busy={busy}>
            <Button ref={acceptRef} variant="primary" size="lg" icon={<CheckCheck size={16} />} shortcut="↵" disabled={busy} onClick={onAccept}>
              Accept {sure.length.toLocaleString()}
            </Button>
          </BusyTip>
        </div>
      </div>
    </div>
  );
}

function AllCaughtUp({ newNames, onShowNames }: { newNames: number; onShowNames: () => void }) {
  const stats = useStats();
  const openSheet = useUI((s) => s.openSheet);
  const go = useUI((s) => s.go);
  const organize = useUI((s) => s.library?.organize ?? false);
  const n = organize ? (stats.data?.toOrganize ?? 0) + (stats.data?.accepted ?? 0) : 0;
  const unsorted = stats.data?.unsorted ?? 0;
  return (
    <EmptyState
      icon={<PartyPopper size={26} />}
      title={n > 0 ? "All caught up — ready to organize" : "All caught up"}
      action={
        <div className="caught-up__actions">
          {newNames > 0 && <Button onClick={onShowNames}>Check {plural(newNames, "new name")}</Button>}
          {n > 0 ? (
            <Button variant="primary" icon={<Wand2 size={15} />} onClick={() => openSheet("organize")}>
              Organize {plural(n, "item")}…
            </Button>
          ) : (
            <Button onClick={() => go({ kind: "list", list: "all" })}>Back to library</Button>
          )}
        </div>
      }
    >
      {n > 0
        ? `${plural(n, "item")} ${n === 1 ? "has" : "have"} a place now. Next, Archivist can move the files into matching folders. You’ll see a preview first.`
        : "Nothing needs your review. New files will show up here with a suggested place."}
      {unsorted > 0 && (
        <>
          {" "}
          <button type="button" className="link" onClick={() => go({ kind: "list", list: "unsorted" })}>
            {plural(unsorted, "item")} {unsorted === 1 ? "is" : "are"} still unsorted.
          </button>
        </>
      )}
    </EmptyState>
  );
}

export function Breadcrumb({ path, size = "md" }: { path: ItemProposal["suggestion"]; size?: "md" | "lg" }) {
  if (!path.length) return <span className="crumbs__none">No place found yet</span>;
  return (
    <div className={`crumbs crumbs--${size}`} aria-label={`Suggested place: ${path.map((p) => p.name + (p.isNew ? " (new)" : "")).join(", then ")}`}>
      {path.map((n, i) => (
        <span key={n.id} className="crumbs__part">
          {i > 0 && <ChevronRight size={size === "lg" ? 14 : 12} className="crumbs__sep" aria-hidden />}
          <span className={["chip", n.isNew && "chip--fresh"].filter(Boolean).join(" ")} title={n.isNew ? "New in your library: added when you accept" : undefined}>
            {n.name}
            {n.isNew && <Sparkles size={10} className="chip__new" aria-hidden />}
          </span>
        </span>
      ))}
    </div>
  );
}

/** "Choose a publisher › The Invisibles": the known part of a place, and what is missing above it. */
function PartialBreadcrumb({ needs, size = "md" }: { needs: { type: string; name: string; missing: string }; size?: "md" | "lg" }) {
  return (
    <div className={`crumbs crumbs--${size}`} aria-label={`${levelLabel(needs.type)} “${needs.name}”, ${levelLabel(needs.missing).toLowerCase()} still to choose`}>
      <span className="crumbs__part">
        <span className="chip chip--missing">{levelLabel(needs.missing)}?</span>
      </span>
      <span className="crumbs__part">
        <ChevronRight size={size === "lg" ? 14 : 12} className="crumbs__sep" aria-hidden />
        <span className="chip">{needs.name}</span>
      </span>
    </div>
  );
}

/** The card's confidence word: never "Sure" unless the core says so (a place missing a level is "Unsure"). */
function shownConfidence(p: ItemProposal) {
  return p.confident ? p.confidence : p.missing ? 0 : Math.min(p.confidence, HIGH_CONFIDENCE - 0.001);
}

function ConfidenceBadge({ p }: { p: ItemProposal }) {
  const c = confidenceLabel(shownConfidence(p));
  return (
    <Tooltip content={c.hint}>
      <span className="conf-wrap">
        <Badge tone={c.tone}>{c.label}</Badge>
      </span>
    </Tooltip>
  );
}

function CardFlow({
  items,
  total,
  done,
  busy,
  onAccept,
  onChange,
  onLeave,
  pickerOpen,
  follow,
  levels,
}: {
  items: ItemProposal[];
  total: number;
  done: number;
  busy: boolean;
  onAccept: (p: ItemProposal) => void;
  onChange: (p: ItemProposal) => void;
  onLeave: (p: ItemProposal) => void;
  pickerOpen: boolean;
  /** Show this item next (a sibling of the one just placed). */
  follow: { id: number } | null;
  levels: string[];
}) {
  // The card on screen is tracked by item, not position: the queue is re-sorted whenever
  // suggestions change (a sibling gets one after a placement).
  const [currentId, setCurrentId] = useState<number | null>(null);
  const order = useRef<number[]>([]);
  let p = items.find((x) => x.id === currentId);
  if (!p) {
    // The card was handled: the one that came after it, else the first.
    const prev = order.current;
    const at = currentId == null ? -1 : prev.indexOf(currentId);
    const byId = new Map(items.map((x) => [x.id, x]));
    p = [...prev.slice(at + 1), ...prev.slice(0, Math.max(at, 0))].map((id) => byId.get(id)).find(Boolean) ?? items[0];
  }
  const shownId = p?.id ?? null;
  useEffect(() => {
    if (shownId != null && shownId !== currentId) setCurrentId(shownId);
    order.current = items.map((x) => x.id);
  }, [shownId, currentId, items]);
  useEffect(() => {
    if (follow && items.some((x) => x.id === follow.id)) setCurrentId(follow.id);
    // Only when a new follow arrives.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [follow]);
  const i = p ? items.indexOf(p) : 0;
  const step = useCallback(
    (by: number) => {
      const next = items[(i + by + items.length) % items.length];
      if (next) setCurrentId(next.id);
    },
    [items, i],
  );
  const acceptRef = useRef<HTMLButtonElement>(null);
  const changeRef = useRef<HTMLButtonElement>(null);
  const canAccept = !!p && p.suggestion.length > 0;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (pickerOpen || useUI.getState().sheet || !p) return;
      // Keys pressed in a menu, button, field or dialog belong to it (F1).
      if (isForControl(e, { buttons: false }) || document.querySelector("[role=dialog]") || e.metaKey || e.ctrlKey || e.altKey) return;
      // Enter on a focused button is that button's click.
      if (e.key === "Enter" && !isForControl(e)) {
        e.preventDefault();
        if (canAccept) onAccept(p);
        else onChange(p);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        step(1);
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        step(-1);
      } else if (e.key.toLowerCase() === "c") {
        e.preventDefault();
        if (busy) toast({ title: BUSY_HINT });
        else onChange(p);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [p, items.length, onAccept, onChange, pickerOpen, canAccept, busy, step]);

  useEffect(() => {
    (canAccept ? acceptRef : changeRef).current?.focus({ preventScroll: true });
  }, [p?.id, canAccept]);

  if (!p) return null;
  const c = confidenceLabel(shownConfidence(p));
  const needs = missingAbove(p, levels);
  const chooseLabel = needs ? `Choose a ${levelLabel(needs.missing).toLowerCase()}` : "Choose a place";

  return (
    <div className="flow">
      <div className="flow__progress">
        <span>
          {done > 0 ? `${done.toLocaleString()} done · ` : ""}
          {items.length.toLocaleString()} to check
        </span>
        <ProgressBar value={done} max={total} size="sm" tone="success" label="Review progress" />
      </div>

      <article className="flow-card card" key={p.id} aria-label={`Review ${p.item.title}`}>
        <div className="flow-card__head">
          <Cover title={p.item.title} seed={coverSeed(p.item)} cover={p.item} />
          <div className="flow-card__titles">
            <h2 data-selectable>{p.item.title}</h2>
            <Truncate className="flow-card__file mono">{p.fileName}</Truncate>
            <div className="flow-card__badges">
              <ConfidenceBadge p={p} />
              {p.item.onlineOnly && <Badge icon={<Cloud size={12} />}>Online only</Badge>}
            </div>
          </div>
        </div>

        <div className="flow-card__suggest">
          <span className="flow-card__label">{canAccept ? (c.label === "Unsure" ? "Best guess" : "Suggested place") : "Where does it go?"}</span>
          {needs ? <PartialBreadcrumb needs={needs} size="lg" /> : <Breadcrumb path={p.suggestion} size="lg" />}
        </div>

        {p.signals.length > 0 && (
          <div className="flow-card__why">
            <span className="flow-card__label">Clues</span>
            <ul role="list">
              {p.signals.slice(0, 4).map((s, k) => (
                <li key={k} title={clueStrength(s.confidence)}>
                  <span className={`clue-dot clue-dot--${s.confidence >= 0.85 ? "strong" : s.confidence >= 0.6 ? "good" : "weak"}`} aria-hidden />
                  {clueText(s)}
                </li>
              ))}
            </ul>
          </div>
        )}

        <div className="flow-card__actions">
          <IconButton label="Previous" shortcut="←" icon={<ArrowLeft size={16} />} variant="secondary" onClick={() => step(-1)} disabled={items.length < 2} />
          <Button variant="ghost" icon={<SkipForward size={15} />} onClick={() => step(1)} disabled={items.length < 2}>
            Skip
          </Button>
          <div className="spacer" />
          <BusyTip busy={busy}>
            <Button variant="ghost" icon={<Inbox size={14} />} disabled={busy} onClick={() => onLeave(p)} className="flow-card__leave">
              Leave unsorted
            </Button>
          </BusyTip>
          <BusyTip busy={busy}>
            <Button ref={changeRef} variant={canAccept ? "secondary" : "primary"} icon={<Pencil size={14} />} disabled={busy} onClick={() => onChange(p)}>
              {canAccept ? "Change" : chooseLabel}
            </Button>
          </BusyTip>
          {canAccept && (
            <BusyTip busy={busy}>
              <Button ref={acceptRef} variant="primary" icon={<Check size={15} />} shortcut="↵" disabled={busy} onClick={() => onAccept(p)}>
                Accept
              </Button>
            </BusyTip>
          )}
        </div>
      </article>
      <p className="flow__keys" aria-hidden>
        <kbd>↵</kbd> accept · <kbd>→</kbd> skip · <kbd>C</kbd> change
      </p>
    </div>
  );
}

function ReviewList({
  items,
  busy,
  levels,
  onAccept,
  onAcceptGroup,
  onChange,
}: {
  items: ItemProposal[];
  busy: boolean;
  levels: string[];
  onAccept: (p: ItemProposal) => void;
  onAcceptGroup: (g: ReviewGroup) => void;
  onChange: (p: ItemProposal) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  // A row per group, its items below it while it is open; then what stands alone.
  const rows = useMemo(() => {
    const { groups, single } = groupProposals(items);
    const out: { key: string; group?: ReviewGroup; item?: ItemProposal; inside?: boolean }[] = [];
    for (const group of groups) {
      out.push({ key: `g:${group.key}`, group });
      if (open.has(group.key)) out.push(...group.items.map((item) => ({ key: String(item.id), item, inside: true })));
    }
    out.push(...single.map((item) => ({ key: String(item.id), item })));
    return out;
  }, [items, open]);
  const v = useVirtualizer({ count: rows.length, getScrollElement: () => ref.current, estimateSize: () => 68, getItemKey: (i) => rows[i].key, overscan: 8 });
  const toggle = (key: string) =>
    setOpen((was) => {
      const next = new Set(was);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  return (
    <div className="rlist" ref={ref}>
      <ul role="list" style={{ height: v.getTotalSize(), position: "relative", margin: 0, padding: 0 }}>
        {v.getVirtualItems().map((row) => {
          const { group: g, item: p, inside } = rows[row.index];
          const at = { transform: `translateY(${row.start}px)` };
          if (g) {
            const shown = open.has(g.key);
            const first = g.items[0].item;
            return (
              <li key={row.key} className="rlist__row" style={at}>
                <button type="button" className="rlist__group" aria-expanded={shown} onClick={() => toggle(g.key)}>
                  {shown ? <ChevronDown size={14} aria-hidden /> : <ChevronRight size={14} aria-hidden />}
                  <Cover title={g.name} seed={coverSeed(first)} cover={first} size="sm" />
                  <span className="rlist__main">
                    <Truncate className="rlist__name">{g.name}</Truncate>
                    <span className="rlist__count">{plural(g.items.length, "item")}</span>
                  </span>
                </button>
                <div className="rlist__actions">
                  <BusyTip busy={busy}>
                    <Button size="sm" variant="secondary" icon={<CheckCheck size={14} />} disabled={busy} aria-label={`Accept all ${g.items.length.toLocaleString()} in ${g.name}`} onClick={() => onAcceptGroup(g)}>
                      Accept all {g.items.length.toLocaleString()}
                    </Button>
                  </BusyTip>
                </div>
              </li>
            );
          }
          if (!p) return null;
          const needs = missingAbove(p, levels);
          return (
            <li key={row.key} className={["rlist__row", inside && "rlist__row--inside"].filter(Boolean).join(" ")} style={at}>
              <Cover title={p.item.title} seed={coverSeed(p.item)} cover={p.item} size="sm" />
              <div className="rlist__main">
                <div className="rlist__title">
                  <Truncate>{p.item.title}</Truncate>
                  <ConfidenceBadge p={p} />
                </div>
                {needs ? <PartialBreadcrumb needs={needs} /> : <Breadcrumb path={p.suggestion} />}
              </div>
              <div className="rlist__actions">
                <BusyTip busy={busy}>
                  <Button size="sm" variant="ghost" disabled={busy} onClick={() => onChange(p)}>
                    Change
                  </Button>
                </BusyTip>
                {p.suggestion.length > 0 && (
                  <BusyTip busy={busy}>
                    <Button size="sm" variant="secondary" icon={<Check size={14} />} disabled={busy} onClick={() => onAccept(p)}>
                      Accept
                    </Button>
                  </BusyTip>
                )}
              </div>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
