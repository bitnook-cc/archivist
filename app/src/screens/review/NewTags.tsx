import { Check, GitMerge, Pencil, Sparkles, Tags, X } from "lucide-react";
import { useState } from "react";
import type { NodeProposal } from "../../api";
import { useNodeConfirm, useNodeMerge, useNodeReject, useNodeRename, useTree } from "../../api/queries";
import { levelLabel, plural } from "../../lib/format";
import { BUSY_HINT, useBusy } from "../../state/store";
import { Button, DropdownMenu, EmptyState, IconButton, TextField, toast, type MenuEntry } from "../../ui";

export function NewTags({ nodes }: { nodes: NodeProposal[] }) {
  if (!nodes.length)
    return (
      <EmptyState icon={<Tags size={26} />} title="No new names to check">
        When Archivist finds a publisher, series or other name it hasn’t seen before, you can check the spelling here. Accepting items also confirms their names.
      </EmptyState>
    );
  return (
    <div className="ntags">
      <p className="ntags__intro">
        Archivist found these new names in your files. Confirm the ones that look right, fix the spelling, or merge look-alikes. Accepting an item confirms its names too.
      </p>
      <ul role="list" className="ntags__list">
        {nodes.map((n) => (
          <NodeRow key={n.node.id} p={n} />
        ))}
      </ul>
    </div>
  );
}

function NodeRow({ p }: { p: NodeProposal }) {
  const confirm = useNodeConfirm();
  const rename = useNodeRename();
  const merge = useNodeMerge();
  const reject = useNodeReject();
  const tree = useTree();
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(p.node.name);
  const scanning = useBusy();
  const busy = scanning || confirm.isPending || rename.isPending || merge.isPending || reject.isPending;
  const onErr = (e: unknown) => toast({ tone: "error", title: "Couldn't save that", description: String(e) });

  const similarIds = new Set(p.similar.map((s) => s.id));
  const siblings = (tree.data?.nodes ?? [])
    .filter((n) => n.type === p.node.type && n.parentId === p.node.parentId && !similarIds.has(n.id) && n.id !== p.node.id)
    .sort((a, b) => b.count + (b.pending ?? 0) - (a.count + (a.pending ?? 0)))
    .slice(0, 8);
  const mergeTo = (id: number, target: string) =>
    merge.mutate({ id: p.node.id, intoId: id }, { onError: onErr, onSuccess: () => toast({ tone: "success", title: `Merged into ${target}` }) });
  const menu: MenuEntry[] = [
    ...(p.similar.length ? [{ heading: "Looks similar" } as const, ...p.similar.map((s) => ({ label: s.name, onSelect: () => mergeTo(s.id, s.name) }))] : []),
    ...(p.similar.length && siblings.length ? (["separator"] as const) : []),
    ...(siblings.length ? [{ heading: `Other ${levelLabel(p.node.type).toLowerCase()}` } as const, ...siblings.map((s) => ({ label: s.name, onSelect: () => mergeTo(s.id, s.name) }))] : []),
  ];

  return (
    <li className="ntag card" title={scanning ? BUSY_HINT : undefined}>
      <div className="ntag__icon"><Sparkles size={16} /></div>
      <div className="ntag__main">
        {editing ? (
          <form
            className="ntag__rename"
            onSubmit={(e) => {
              e.preventDefault();
              if (!name.trim()) return;
              rename.mutate({ id: p.node.id, name: name.trim() }, { onError: onErr, onSuccess: () => setEditing(false) });
            }}
          >
            <TextField autoFocus aria-label="New name" value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Escape" && (e.stopPropagation(), setEditing(false))} />
            <Button type="submit" size="sm" variant="primary" loading={rename.isPending}>Save</Button>
            <Button size="sm" variant="ghost" onClick={() => setEditing(false)}>Cancel</Button>
          </form>
        ) : (
          <div className="ntag__title">
            <strong>{p.node.name}</strong>
            <span className="ntag__type">New {levelLabel(p.node.type).toLowerCase()}</span>
          </div>
        )}
        <p className="ntag__meta">
          {p.parentPath.length > 0 && <>In {p.parentPath.map((n) => n.name).join(" › ")} · </>}
          {plural(p.itemCount, "item")}
          {p.examples.length > 0 && <>: {p.examples.slice(0, 2).join(", ")}{p.itemCount > 2 ? "…" : ""}</>}
        </p>
        {p.similar.length > 0 && !editing && (
          <p className="ntag__similar">
            Looks like <strong>{p.similar[0].name}</strong>.{" "}
            <button type="button" className="link" onClick={() => mergeTo(p.similar[0].id, p.similar[0].name)} disabled={busy}>
              Merge into “{p.similar[0].name}”
            </button>
          </p>
        )}
      </div>
      {!editing && (
        <div className="ntag__actions">
          <IconButton label="Rename" icon={<Pencil size={15} />} onClick={() => setEditing(true)} disabled={busy} />
          {menu.length > 0 && (
            <DropdownMenu trigger={<IconButton label="Merge into…" icon={<GitMerge size={15} />} disabled={busy} />} items={menu} />
          )}
          <IconButton label="Reject" icon={<X size={16} />} disabled={busy} onClick={() => reject.mutate(p.node.id, { onError: onErr, onSuccess: () => toast({ title: `Rejected “${p.node.name}”`, description: "Its items went back to Unsorted." }) })} />
          <Button size="sm" variant="primary" icon={<Check size={14} />} loading={confirm.isPending} disabled={busy} onClick={() => confirm.mutate(p.node.id, { onError: onErr })}>
            Confirm
          </Button>
        </div>
      )}
    </li>
  );
}
