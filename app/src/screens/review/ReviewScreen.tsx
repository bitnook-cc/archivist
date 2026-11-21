import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowLeft, Check, CheckCheck, ChevronRight, LayoutList, Pencil, PartyPopper, RectangleVertical, SkipForward, Sparkles, TriangleAlert, Wand2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { ItemProposal } from "../../api";
import { useAccept, useProposals, useStats } from "../../api/queries";
import { confidenceLabel, coverSeed, fieldLabel, HIGH_CONFIDENCE, plural, sourceLabel } from "../../lib/format";
import { useUI } from "../../state/store";
import { Badge, Button, Count, Cover, EmptyState, IconButton, Loading, ProgressBar, Segmented, toast, Toolbar, Tooltip, Truncate } from "../../ui";
import { HierarchyPicker } from "./HierarchyPicker";
import { NewTags } from "./NewTags";
import "./review.css";

type Tab = "items" | "tags";

export function ReviewScreen() {
  const proposals = useProposals();
  const accept = useAccept();
  const [tab, setTab] = useState<Tab>("items");
  const [mode, setMode] = useState<"cards" | "list">("cards");
  const [accepted, setAccepted] = useState<Set<number>>(new Set());
  const [pickerFor, setPickerFor] = useState<ItemProposal | null>(null);

  const items = useMemo(() => (proposals.data?.items ?? []).filter((p) => !accepted.has(p.id)), [proposals.data, accepted]);
  const nodes = proposals.data?.nodes ?? [];
  const high = items.filter((p) => p.confidence >= HIGH_CONFIDENCE);

  // Auto-switch to tags tab if only tags are pending.
  useEffect(() => {
    if (proposals.isSuccess && items.length === 0 && nodes.length > 0 && tab === "items" && accepted.size === 0) setTab("tags");
  }, [proposals.isSuccess, items.length, nodes.length, tab, accepted.size]);

  function doAccept(ps: ItemProposal[], nodeId?: number, path?: string[]) {
    const ids = ps.map((p) => p.id);
    setAccepted((s) => new Set([...s, ...ids]));
    accept.mutate(
      { ids, nodeId },
      {
        onError: (e) => {
          setAccepted((s) => {
            const n = new Set(s);
            ids.forEach((i) => n.delete(i));
            return n;
          });
          toast({ tone: "error", title: "Couldn't save that", description: String(e) });
        },
      },
    );
    if (ps.length > 1) toast({ tone: "success", title: `Accepted ${plural(ps.length, "item")}` });
    else if (path) toast({ tone: "success", title: "Moved to a new place", description: path.join(" › ") });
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
          <button type="button" role="tab" aria-selected={tab === "tags"} className={["tab", tab === "tags" && "is-active"].filter(Boolean).join(" ")} onClick={() => setTab("tags")}>
            New tags <Count value={nodes.length} tone={tab === "tags" ? "primary" : "neutral"} />
          </button>
        </div>
        <div className="spacer" />
        {tab === "items" && items.length > 0 && (
          <>
            <Segmented
              label="Review style"
              value={mode}
              onChange={setMode}
              options={[
                { value: "cards", label: "One at a time", icon: <RectangleVertical size={15} />, iconOnly: true },
                { value: "list", label: "List", icon: <LayoutList size={15} />, iconOnly: true },
              ]}
            />
            <Tooltip content={`Accept every suggestion Archivist is at least ${Math.round(HIGH_CONFIDENCE * 100)}% sure about`}>
              <Button variant="secondary" icon={<CheckCheck size={15} />} disabled={!high.length} onClick={() => doAccept(high)}>
                <span className="wide-only">Accept all high-confidence ({high.length})</span>
                <span className="narrow-only">Accept {high.length} sure</span>
              </Button>
            </Tooltip>
          </>
        )}
      </Toolbar>
      <div className="review__body">
        {proposals.isLoading ? (
          <Loading label="Gathering suggestions…" />
        ) : proposals.isError ? (
          <EmptyState icon={<TriangleAlert size={26} />} title="Couldn't load suggestions" action={<Button onClick={() => proposals.refetch()}>Try again</Button>}>
            {String(proposals.error)}
          </EmptyState>
        ) : tab === "tags" ? (
          <NewTags nodes={nodes} />
        ) : items.length === 0 ? (
          <AllCaughtUp />
        ) : mode === "cards" ? (
          <CardFlow items={items} total={items.length + accepted.size} done={accepted.size} onAccept={(p) => doAccept([p])} onChange={setPickerFor} pickerOpen={!!pickerFor} />
        ) : (
          <ReviewList items={items} onAccept={(p) => doAccept([p])} onChange={setPickerFor} />
        )}
      </div>
      <HierarchyPicker
        open={!!pickerFor}
        onOpenChange={(o) => !o && setPickerFor(null)}
        current={pickerFor?.suggestion ?? []}
        title={pickerFor ? `Where does “${pickerFor.item.title}” belong?` : undefined}
        onPick={(nodeId, path) => {
          if (pickerFor) doAccept([pickerFor], nodeId, path);
          setPickerFor(null);
        }}
      />
    </>
  );
}

function AllCaughtUp() {
  const stats = useStats();
  const openSheet = useUI((s) => s.openSheet);
  const go = useUI((s) => s.go);
  const n = stats.data?.toOrganize ?? 0;
  return (
    <EmptyState
      icon={<PartyPopper size={26} />}
      title="All caught up"
      action={
        n > 0 ? (
          <Button variant="primary" icon={<Wand2 size={15} />} onClick={() => openSheet("organize")}>
            Organize {plural(n, "item")}…
          </Button>
        ) : (
          <Button onClick={() => go({ kind: "list", list: "all" })}>Back to library</Button>
        )
      }
    >
      {n > 0
        ? "Nice. Next, let Archivist move the accepted files into their folders. You’ll see a preview first."
        : "Nothing needs your review. New files will show up here with a suggested place."}
    </EmptyState>
  );
}

export function Breadcrumb({ path, size = "md" }: { path: ItemProposal["suggestion"]; size?: "md" | "lg" }) {
  return (
    <div className={`crumbs crumbs--${size}`} aria-label={`Suggested place: ${path.map((p) => p.name).join(", then ")}`}>
      {path.map((n, i) => (
        <span key={n.id} className="crumbs__part">
          {i > 0 && <ChevronRight size={size === "lg" ? 14 : 12} className="crumbs__sep" aria-hidden />}
          <span className={["chip", n.isNew && "chip--new"].filter(Boolean).join(" ")} title={n.isNew ? "New — will be created" : undefined}>
            {n.isNew && <Sparkles size={11} aria-hidden />}
            {n.name}
          </span>
        </span>
      ))}
    </div>
  );
}

function ConfidenceBadge({ value }: { value: number }) {
  const c = confidenceLabel(value);
  return <Badge tone={c.tone}>{c.label} · {Math.round(value * 100)}%</Badge>;
}

function CardFlow({
  items,
  total,
  done,
  onAccept,
  onChange,
  pickerOpen,
}: {
  items: ItemProposal[];
  total: number;
  done: number;
  onAccept: (p: ItemProposal) => void;
  onChange: (p: ItemProposal) => void;
  pickerOpen: boolean;
}) {
  const [index, setIndex] = useState(0);
  const i = Math.min(index, items.length - 1);
  const p = items[i];
  const acceptRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (pickerOpen || useUI.getState().sheet) return;
      const t = e.target as HTMLElement;
      if (t.tagName === "INPUT" || t.tagName === "TEXTAREA") return;
      if (e.key === "Enter" && !t.closest("button")) { e.preventDefault(); onAccept(p); }
      else if (e.key === "ArrowRight") { e.preventDefault(); setIndex((x) => (x + 1) % items.length); }
      else if (e.key === "ArrowLeft") { e.preventDefault(); setIndex((x) => (x - 1 + items.length) % items.length); }
      else if (e.key.toLowerCase() === "c" && !e.metaKey && !e.ctrlKey) { e.preventDefault(); onChange(p); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [p, items.length, onAccept, onChange, pickerOpen]);

  useEffect(() => {
    acceptRef.current?.focus({ preventScroll: true });
  }, [p?.id]);

  if (!p) return null;
  const isNew = p.suggestion.some((n) => n.isNew);

  return (
    <div className="flow">
      <div className="flow__progress">
        <span>
          {done > 0 ? `${done} done · ` : ""}
          {plural(items.length, "item")} left
        </span>
        <ProgressBar value={done} max={total} size="sm" tone="success" label="Review progress" />
      </div>

      <article className="flow-card card" key={p.id} aria-label={`Review ${p.item.title}`}>
        <div className="flow-card__head">
          <Cover title={p.item.title} seed={coverSeed(p.item)} thumb={p.item.thumb} />
          <div className="flow-card__titles">
            <h2 data-selectable>{p.item.title}</h2>
            <Truncate className="flow-card__file mono">{p.fileName}</Truncate>
            <div className="flow-card__badges">
              <ConfidenceBadge value={p.confidence} />
              {isNew && <Badge tone="accent">Includes a new tag</Badge>}
            </div>
          </div>
        </div>

        <div className="flow-card__suggest">
          <span className="flow-card__label">Suggested place</span>
          <Breadcrumb path={p.suggestion} size="lg" />
        </div>

        {p.signals.length > 0 && (
          <div className="flow-card__why">
            <span className="flow-card__label">Why</span>
            <ul role="list">
              {p.signals.slice(0, 4).map((s, k) => (
                <li key={k}>
                  {fieldLabel(s.key)} <strong>{s.value}</strong> <span className="muted">· {sourceLabel(s.source).toLowerCase()}</span>
                </li>
              ))}
            </ul>
          </div>
        )}

        <div className="flow-card__actions">
          <IconButton label="Previous" shortcut="←" icon={<ArrowLeft size={16} />} variant="secondary" onClick={() => setIndex((x) => (x - 1 + items.length) % items.length)} disabled={items.length < 2} />
          <div className="spacer" />
          <Button variant="ghost" icon={<SkipForward size={15} />} shortcut="→" onClick={() => setIndex((x) => (x + 1) % items.length)} disabled={items.length < 2}>
            Skip
          </Button>
          <Button variant="secondary" icon={<Pencil size={14} />} shortcut="C" onClick={() => onChange(p)}>
            Change
          </Button>
          <Button ref={acceptRef} variant="primary" icon={<Check size={15} />} shortcut="↵" onClick={() => onAccept(p)}>
            Accept
          </Button>
        </div>
      </article>
    </div>
  );
}

function ReviewList({ items, onAccept, onChange }: { items: ItemProposal[]; onAccept: (p: ItemProposal) => void; onChange: (p: ItemProposal) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const v = useVirtualizer({ count: items.length, getScrollElement: () => ref.current, estimateSize: () => 68, overscan: 8 });
  return (
    <div className="rlist" ref={ref}>
      <ul role="list" style={{ height: v.getTotalSize(), position: "relative", margin: 0, padding: 0 }}>
        {v.getVirtualItems().map((row) => {
          const p = items[row.index];
          return (
            <li key={p.id} className="rlist__row" style={{ transform: `translateY(${row.start}px)` }}>
              <Cover title={p.item.title} seed={coverSeed(p.item)} thumb={p.item.thumb} size="sm" />
              <div className="rlist__main">
                <div className="rlist__title">
                  <Truncate>{p.item.title}</Truncate>
                  <ConfidenceBadge value={p.confidence} />
                </div>
                <Breadcrumb path={p.suggestion} />
              </div>
              <div className="rlist__actions">
                <Button size="sm" variant="ghost" onClick={() => onChange(p)}>
                  Change
                </Button>
                <Button size="sm" variant="secondary" icon={<Check size={14} />} onClick={() => onAccept(p)}>
                  Accept
                </Button>
              </div>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
