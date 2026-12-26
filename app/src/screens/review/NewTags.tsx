import { Check, MoreHorizontal, Pencil, Sparkles, Tags, Undo2 } from "lucide-react";
import { useState } from "react";
import type { NodeProposal } from "../../api";
import { useNodeConfirm, useNodeMerge, useNodeReject, useNodeRename, useTree, settle } from "../../api/queries";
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
        Archivist found these new names in your files. If a name looks right, say so. If it’s misspelled or the same as one you already have, use the menu next to it. Accepting an item confirms its names too.
      </p>
      <ul role="list" className="ntags__list">
        {nodes.map((n) => (
          <NodeRow key={n.node.id} p={n} />
        ))}
      </ul>
    </div>
  );
}

/** How long a merge or removal waits for "Undo" before it happens (F14). */
export const UNDO_WINDOW = 6000;

/**
 * Merging a name into another and removing it can't be taken back in the catalog, so they wait
 * a moment first: the row goes away at once, a toast offers "Undo", and only then does the
 * change happen. Undo (or leaving before then) changes nothing.
 */
export function afterUndoWindow(opts: { title: string; description?: string; run: () => void; hide: (hidden: boolean) => void }) {
  opts.hide(true);
  let undone = false;
  const timer = setTimeout(() => !undone && opts.run(), UNDO_WINDOW);
  toast({
    title: opts.title,
    description: opts.description,
    duration: UNDO_WINDOW,
    action: {
      label: "Undo",
      onClick: () => {
        undone = true;
        clearTimeout(timer);
        opts.hide(false);
      },
    },
  });
}

function NodeRow({ p }: { p: NodeProposal }) {
  const confirm = useNodeConfirm();
  const rename = useNodeRename();
  const merge = useNodeMerge();
  const reject = useNodeReject();
  const tree = useTree();
  const [editing, setEditing] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const [name, setName] = useState(p.node.name);
  const scanning = useBusy();
  const busy = scanning || confirm.isPending || rename.isPending || merge.isPending || reject.isPending;
  const onErr = (e: unknown) => toast({ tone: "error", title: "Couldn't save that", description: String(e) });

  const similarIds = new Set(p.similar.map((s) => s.id));
  // Merge candidates: other values of the type (a value shows once per parent in the tree; once here).
  const seen = new Set<number>();
  const siblings = (tree.data?.nodes ?? [])
    .filter((n) => n.type === p.node.type && !similarIds.has(n.id) && n.id !== p.node.id && !seen.has(n.id) && !!seen.add(n.id))
    .sort((a, b) => b.count + (b.pending ?? 0) - (a.count + (a.pending ?? 0)))
    .slice(0, 8);
  const failedLater = (e: unknown) => {
    setWaiting(false);
    onErr(e);
  };
  const mergeTo = (id: number, target: string) =>
    afterUndoWindow({
      title: `“${p.node.name}” will be merged into ${target}`,
      hide: setWaiting,
      run: () => settle(merge.mutateAsync({ id: p.node.id, intoId: id }), { onError: failedLater }),
    });
  const doReject = () =>
    afterUndoWindow({
      title: `“${p.node.name}” will be removed`,
      description: "Its items go back to Unsorted.",
      hide: setWaiting,
      run: () => settle(reject.mutateAsync(p.node.id), { onError: failedLater }),
    });
  // Everything but the main answer sits in one menu: rename, merge into another name, or drop it.
  const mergeTargets = [...p.similar, ...siblings];
  const menu: MenuEntry[] = [
    { label: "Rename…", icon: <Pencil size={15} />, onSelect: () => setEditing(true) },
    ...(mergeTargets.length
      ? ["separator" as const, { heading: `Same as another ${levelLabel(p.node.type).toLowerCase()}` } as const, ...mergeTargets.map((s) => ({ label: s.name, onSelect: () => mergeTo(s.id, s.name) }))]
      : []),
    "separator",
    { label: "Not a real name", icon: <Undo2 size={15} />, onSelect: doReject },
  ];

  if (waiting) return null;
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
              settle(rename.mutateAsync({ id: p.node.id, name: name.trim() }), { onError: onErr, onSuccess: () => setEditing(false) });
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
              Use “{p.similar[0].name}” instead
            </button>
          </p>
        )}
      </div>
      {!editing && (
        <div className="ntag__actions">
          <Button size="sm" variant="secondary" icon={<Check size={14} />} loading={confirm.isPending} disabled={busy} onClick={() => settle(confirm.mutateAsync(p.node.id), { onError: onErr })}>
            Looks right
          </Button>
          <DropdownMenu trigger={<IconButton label={`More for “${p.node.name}”`} icon={<MoreHorizontal size={16} />} disabled={busy} />} items={menu} />
        </div>
      )}
    </li>
  );
}
