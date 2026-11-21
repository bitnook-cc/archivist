import { ChevronRight, CornerDownLeft, Plus } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { NodeRef, OntologyNode } from "../../api";
import { useNodeCreate, useTree } from "../../api/queries";
import { levelLabel } from "../../lib/format";
import { Dialog, Loading, SearchField, toast } from "../../ui";

interface Option {
  kind: "node" | "create";
  id?: number;
  path: string[];
  label: string;
}

/** Choose (or create) the destination node for an item, with type-ahead search. */
export function HierarchyPicker({
  open,
  onOpenChange,
  current,
  onPick,
  title = "Choose a place",
}: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  /** Current suggestion, used as context for creating a new node. */
  current: NodeRef[];
  onPick: (nodeId: number, path: string[]) => void;
  title?: string;
}) {
  const tree = useTree();
  const create = useNodeCreate();
  const [q, setQ] = useState("");
  const [active, setActive] = useState(0);
  const listRef = useRef<HTMLUListElement>(null);

  useEffect(() => {
    if (open) {
      setQ("");
      setActive(0);
    }
  }, [open]);

  const leafType = tree.data?.types.filter((t) => t.hierarchical).slice(-1)[0]?.id;
  // A new leaf goes next to the suggested one, or under the deepest suggested node
  // when the suggestion stopped above the leaf level.
  const last = current[current.length - 1];
  const parent = !last ? null : last.type === leafType ? (current.length > 1 ? current[current.length - 2] : null) : last;

  const all = useMemo(() => {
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
    return nodes
      .filter((n) => n.type === leafType)
      .map((n) => ({ id: n.id, path: pathOf(n), hay: pathOf(n).join(" ").toLowerCase(), count: n.count }))
      .sort((a, b) => a.path.join("/").localeCompare(b.path.join("/"), undefined, { numeric: true }));
  }, [tree.data, leafType]);

  const options: Option[] = useMemo(() => {
    const terms = q.toLowerCase().split(/\s+/).filter(Boolean);
    const matches = (terms.length ? all.filter((o) => terms.every((t) => o.hay.includes(t))) : all).slice(0, 80);
    const out: Option[] = matches.map((m) => ({ kind: "node", id: m.id, path: m.path, label: m.path[m.path.length - 1] }));
    const name = q.trim();
    if (name && leafType && !all.some((o) => o.path[o.path.length - 1].toLowerCase() === name.toLowerCase() && (!parent || o.path.includes(parent.name)))) {
      const base = parent ? current.slice(0, current.findIndex((n) => n.id === parent.id) + 1).map((n) => n.name) : [];
      out.push({ kind: "create", path: [...base, name], label: name });
    }
    return out;
  }, [all, q, leafType, parent, current]);

  useEffect(() => {
    setActive(0);
  }, [q]);
  useEffect(() => {
    listRef.current?.querySelector<HTMLElement>(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  async function choose(o: Option) {
    if (o.kind === "node" && o.id != null) {
      onPick(o.id, o.path);
      return;
    }
    try {
      const node = await create.mutateAsync({ type: leafType!, name: o.label, parentId: parent?.id ?? null });
      onPick(node.id, o.path);
    } catch (e) {
      toast({ tone: "error", title: "Couldn't create that", description: String(e) });
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange} title={title} description={`Pick a ${leafType ? levelLabel(leafType).toLowerCase() : "place"}, or type a new name to create one.`} size="md">
      <div className="picker">
        <SearchField
          autoFocus
          value={q}
          onChange={setQ}
          placeholder={`Search ${leafType ? levelLabel(leafType).toLowerCase() : ""}…`}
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
                key={o.kind === "node" ? o.id : "create"}
                id={`picker-opt-${i}`}
                data-index={i}
                role="option"
                aria-selected={i === active}
                className={["picker__opt", i === active && "is-active", o.kind === "create" && "picker__opt--create"].filter(Boolean).join(" ")}
                onMouseMove={() => setActive(i)}
                onClick={() => choose(o)}
              >
                {o.kind === "create" ? (
                  <>
                    <Plus size={15} />
                    <span className="picker__path">
                      Create <strong>“{o.label}”</strong>
                      {parent && <span className="picker__in"> in {parent.name}</span>}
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
                  </span>
                )}
                {i === active && <CornerDownLeft size={13} className="picker__enter" aria-hidden />}
              </li>
            ))}
          </ul>
        )}
      </div>
    </Dialog>
  );
}
