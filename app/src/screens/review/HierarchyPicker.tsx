import { ChevronRight, CornerDownLeft, Plus } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { NodeRef, OntologyNode } from "../../api";
import { useTree } from "../../api/queries";
import { levelLabel } from "../../lib/format";
import { Dialog, Loading, SearchField } from "../../ui";

interface Option {
  kind: "node" | "create";
  id?: number;
  path: string[];
  label: string;
  /** The place Archivist suggested: listed first so it is easy to find again. */
  suggested?: boolean;
  /** A new place under an existing parent ("Image › Black Cloak"), shown as that path. */
  under?: boolean;
}

/** What the user picked: an existing place, or a new one by its full path (created on save). */
export type Pick =
  | { kind: "node"; nodeId: number; path: string[]; teach: string[] }
  | { kind: "path"; path: string[]; teach: string[] };

export interface TeachCandidate {
  level: string;
  value: string;
}

/**
 * The extracted values a correction to `path` may teach: those found for a level whose chosen
 * name differs ("Marvel Masterworks" found as series, "X-Men" chosen). `levels` are the
 * hierarchy's node types in order.
 */
export function teachOffers(candidates: TeachCandidate[], path: string[], levels: string[]): { value: string; under: string }[] {
  const out: { value: string; under: string }[] = [];
  for (const c of candidates) {
    const at = levels.indexOf(c.level);
    const under = at >= 0 ? path[at] : undefined;
    if (under && under.toLowerCase() !== c.value.toLowerCase() && !out.some((o) => o.value === c.value)) out.push({ value: c.value, under });
  }
  return out;
}

/** "Image / Saga" or "Image › Saga" → ["Image", "Saga"]. */
export function splitPath(text: string): string[] {
  return text
    .split(/\s*[/›>]\s*/)
    .map((p) => p.trim())
    .filter(Boolean);
}

/** Choose (or create) the destination for an item, with type-ahead search. */
export function HierarchyPicker({
  open,
  onOpenChange,
  current,
  teach = [],
  onPick,
  title = "Choose a place",
  below,
}: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  /** Current suggestion, used as context for creating a new place. */
  current: NodeRef[];
  /** Values analysis found that matched nothing known (offered as "Always file … under …", C6). */
  teach?: TeachCandidate[];
  onPick: (pick: Pick) => void;
  title?: string;
  /**
   * The deepest place is known but not what it belongs to (a series without a publisher): the
   * picker then offers that name under each existing parent, and a typed name becomes its parent.
   */
  below?: { type: string; name: string };
}) {
  const tree = useTree();
  const [q, setQ] = useState("");
  const [active, setActive] = useState(0);
  const [taught, setTaught] = useState<Set<string>>(() => new Set());
  const picked = useRef(false);
  const listRef = useRef<HTMLUListElement>(null);

  useEffect(() => {
    if (open) {
      setQ("");
      setActive(0);
      setTaught(new Set());
      picked.current = false;
    }
  }, [open]);

  const leafType = tree.data?.types.filter((t) => t.hierarchical).slice(-1)[0]?.id;
  // A new leaf goes next to the suggested one, or under the deepest suggested node
  // when the suggestion stopped above the leaf level.
  const last = current[current.length - 1];
  const parent = !last ? null : last.type === leafType ? (current.length > 1 ? current[current.length - 2] : null) : last;

  const hierarchical = useMemo(() => tree.data?.types.filter((t) => t.hierarchical).map((t) => t.id) ?? [], [tree.data]);
  // Only when the missing part is the level right above the known name (publisher › series).
  const parentType = below && below.type === leafType && hierarchical.length > 1 ? hierarchical[hierarchical.length - 2] : undefined;

  const [all, parents] = useMemo(() => {
    const nodes = tree.data?.nodes ?? [];
    const byId = new Map(nodes.map((n) => [n.id, n]));
    const pathOf = (n: OntologyNode) => {
      const out: string[] = [];
      let cur: OntologyNode | undefined = n;
      while (cur) {
        out.unshift(cur.name);
        cur = cur.parentId != null ? byId.get(cur.parentId) : undefined;
      }
      return out;
    };
    const of = (type: string | undefined) =>
      nodes
        .filter((n) => n.type === type)
        .map((n) => ({ id: n.id, path: pathOf(n), hay: pathOf(n).join(" ").toLowerCase(), count: n.count }))
        .sort((a, b) => a.path.join("/").localeCompare(b.path.join("/"), undefined, { numeric: true }));
    return [of(leafType), parentType ? of(parentType) : []];
  }, [tree.data, leafType, parentType]);

  const depth = hierarchical.length || 1;
  const options: Option[] = useMemo(() => {
    const terms = q.toLowerCase().replace(/[/›>]/g, " ").split(/\s+/).filter(Boolean);
    let matches = terms.length ? all.filter((o) => terms.every((t) => o.hay.includes(t))) : all;
    const suggestedId = last && last.type === leafType ? last.id : undefined;
    if (!terms.length && suggestedId != null) {
      const s = matches.find((m) => m.id === suggestedId);
      if (s) matches = [s, ...matches.filter((m) => m !== s)];
    }
    const out: Option[] = matches
      .slice(0, 80)
      .map((m) => ({ kind: "node", id: m.id, path: m.path, label: m.path[m.path.length - 1], suggested: m.id === suggestedId }));
    const typed = splitPath(q);
    if (below && parentType) {
      // "The Invisibles" needs a publisher: offer it under each one, or under a typed new one.
      const name = below.name;
      const same = (path: string[]) => path[path.length - 1].toLowerCase() === name.toLowerCase();
      const known = out.filter((o) => same(o.path));
      const under = (terms.length ? parents.filter((o) => terms.every((t) => o.hay.includes(t))) : parents)
        .filter((o) => !all.some((a) => same(a.path) && a.path.slice(0, -1).join("/") === o.path.join("/")))
        .slice(0, 80)
        .map((o): Option => ({ kind: "create", path: [...o.path, name], label: name, under: true }));
      const rest = out.filter((o) => !same(o.path));
      const result = [...known, ...under];
      if (typed.length === 1 && !parents.some((o) => o.path[o.path.length - 1].toLowerCase() === typed[0].toLowerCase()))
        result.push({ kind: "create", path: [typed[0], name], label: name });
      else if (typed.length > 1) result.push({ kind: "create", path: typed, label: typed[typed.length - 1] });
      return [...result, ...(terms.length ? rest : [])];
    }
    if (typed.length && leafType) {
      // A whole path ("Image / Saga") is taken as typed; a single name goes next to the
      // suggested place (F3: items without a suggestion type the whole path).
      const base = typed.length > 1 || !parent ? [] : current.slice(0, current.findIndex((n) => n.id === parent.id) + 1).map((n) => n.name);
      const path = [...base, ...typed];
      const key = path.join("/").toLowerCase();
      if (!all.some((o) => o.path.join("/").toLowerCase() === key)) out.push({ kind: "create", path, label: path[path.length - 1] });
    }
    return out;
  }, [all, parents, below, parentType, q, leafType, parent, current, last]);

  useEffect(() => {
    setActive(0);
  }, [q]);
  useEffect(() => {
    listRef.current?.querySelector<HTMLElement>(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const activeOpt = options[active];
  const levels = hierarchical;
  // Unchecked by default: a correction applies to this item only unless the user says otherwise.
  const offers = activeOpt ? teachOffers(teach, activeOpt.path, levels) : [];
  const chosenTeach = offers.filter((o) => taught.has(o.value)).map((o) => o.value);

  function choose(o: Option) {
    // Once per opening: a double Enter must not place the item twice (F3).
    if (picked.current) return;
    picked.current = true;
    if (o.kind === "node" && o.id != null) onPick({ kind: "node", nodeId: o.id, path: o.path, teach: chosenTeach });
    else onPick({ kind: "path", path: o.path, teach: chosenTeach });
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange} title={title} description={
        below && parentType
          ? `Pick the ${levelLabel(parentType).toLowerCase()} of “${below.name}”, or type a new one.`
          : !parent && depth > 1
          ? `Pick a ${leafType ? levelLabel(leafType).toLowerCase() : "place"}, or type a new place as a path, like “${exampleFor(tree.data?.types.filter((t) => t.hierarchical).map((t) => t.id) ?? [])}”.`
          : `Pick a ${leafType ? levelLabel(leafType).toLowerCase() : "place"}, or type a new name to create one.`
      } size="md">
      <div className="picker">
        <SearchField
          autoFocus
          value={q}
          onChange={setQ}
          placeholder={`Search ${(below && parentType ? levelLabel(parentType) : leafType ? levelLabel(leafType) : "").toLowerCase()}…`}
          aria-controls="picker-list"
          aria-activedescendant={options[active] ? `picker-opt-${active}` : undefined}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") { e.preventDefault(); setActive((a) => Math.min(options.length - 1, a + 1)); }
            else if (e.key === "ArrowUp") { e.preventDefault(); setActive((a) => Math.max(0, a - 1)); }
            else if (e.key === "Enter" && options[active]) { e.preventDefault(); choose(options[active]); }
          }}
        />
        {tree.isLoading ? (
          <Loading />
        ) : (
          <ul className="picker__list" role="listbox" id="picker-list" ref={listRef} aria-label="Places">
            {options.length === 0 && <li className="picker__empty">Nothing matches. Type a name to create it.</li>}
            {options.map((o, i) => (
              <li
                key={o.kind === "node" ? o.id : `create:${o.path.join("/")}`}
                id={`picker-opt-${i}`}
                data-index={i}
                role="option"
                aria-selected={i === active}
                className={["picker__opt", i === active && "is-active", o.kind === "create" && "picker__opt--create"].filter(Boolean).join(" ")}
                onMouseMove={() => setActive(i)}
                onClick={() => choose(o)}
              >
                {o.kind === "create" && o.under ? (
                  <span className="picker__path">
                    <strong>{o.path.slice(0, -1).join(" › ")}</strong>
                    <span className="picker__seg">
                      <ChevronRight size={11} />
                      {o.label}
                    </span>
                    <span className="picker__tag">New</span>
                  </span>
                ) : o.kind === "create" ? (
                  <>
                    <Plus size={15} />
                    <span className="picker__path">
                      Create <strong>“{o.label}”</strong>
                      {o.path.length > 1 && <span className="picker__in"> in {o.path.slice(0, -1).join(" › ")}</span>}
                    </span>
                  </>
                ) : (
                  <span className="picker__path">
                    {o.path.slice(0, -1).map((p, j) => (
                      <span key={j} className="picker__seg">
                        {p}
                        <ChevronRight size={11} />
                      </span>
                    ))}
                    <strong>{o.label}</strong>
                    {o.suggested && <span className="picker__tag">Suggested</span>}
                  </span>
                )}
                {i === active && <CornerDownLeft size={13} className="picker__enter" aria-hidden />}
              </li>
            ))}
          </ul>
        )}
        {offers.map((o) => (
          <label key={o.value} className="picker__always">
            <input
              type="checkbox"
              checked={taught.has(o.value)}
              onChange={(e) =>
                setTaught((t) => {
                  const n = new Set(t);
                  if (e.target.checked) n.add(o.value);
                  else n.delete(o.value);
                  return n;
                })
              }
            />
            <span>
              Always file “{o.value}” under {o.under}
            </span>
          </label>
        ))}
      </div>
    </Dialog>
  );
}

/** "Image / Saga" for comics, from the level names. */
function exampleFor(levels: string[]) {
  const samples: Record<string, string> = { publisher: "Image", series: "Saga", system: "D&D", edition: "5e", category: "Adventures", author: "Ursula K. Le Guin" };
  const parts = levels.slice(0, 2).map((l) => samples[l] ?? levelLabel(l));
  return parts.join(" / ");
}
