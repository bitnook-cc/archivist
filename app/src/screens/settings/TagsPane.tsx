// Settings › Tags: the library's tag groups ("Genre", "Writer", your own), their values, rename,
// merge and remove. Changes apply right away (not part of the settings draft).
import { CalendarRange, ChevronRight, Folder, Pencil, Plus, Trash2 } from "lucide-react";
import { useState, type FormEvent } from "react";
import type { Facet, TagValue } from "../../api";
import { useFacetAdd, useFacetRemove, useFacetRename, useFacets, useNodeMerge, useNodeRename, useTagRuleRemove, useTagRules, useTagValues, settle } from "../../api/queries";
import { plural, showPath } from "../../lib/format";
import { useBusy } from "../../state/store";
import { BUSY_HINT } from "../../state/store";
import { Button, DropdownMenu, IconButton, Loading, TextField, toast } from "../../ui";

const failed = (title: string) => (e: unknown) => toast({ tone: "error", title, description: String(e) });

export function TagsPane() {
  const facets = useFacets();
  const add = useFacetAdd();
  const [name, setName] = useState("");
  const groups = facets.data ?? [];

  function onAdd(e: FormEvent) {
    e.preventDefault();
    const label = name.trim();
    if (!label) return;
    settle(add.mutateAsync(label), {
      onSuccess: (f) => {
        setName("");
        toast({ tone: "success", title: `Added “${f.label}”`, description: "Add its tags in the Details panel of any item." });
      },
      onError: failed("Couldn’t add that group"),
    });
  }

  return (
    <div className="pane">
      <header className="pane__head">
        <h2>Tags</h2>
        <p>
          Tags describe your items: genres, writers, characters and so on. Archivist reads them from your files and look-ups, and you can add your own. They don’t move
          files unless you use a group in Folder structure.
        </p>
      </header>
      {facets.isLoading ? (
        <Loading />
      ) : facets.isError ? (
        <p className="muted">Couldn’t load the tags: {String(facets.error)}</p>
      ) : (
        <ul className="tag-groups" role="list">
          {groups.map((g) => (g.derived ? <DerivedGroup key={g.id} group={g} /> : <Group key={g.id} group={g} />))}
        </ul>
      )}
      <form className="tag-groups__add" onSubmit={onAdd}>
        <TextField aria-label="Name of a new group" placeholder="A new group, for example Universe" value={name} onChange={(e) => setName(e.target.value)} wrapClassName="tag-groups__field" />
        <Button type="submit" icon={<Plus size={15} />} disabled={!name.trim()} loading={add.isPending}>
          Add group
        </Button>
      </form>
      <FolderRules />
    </div>
  );
}

/** Folder rules: "Everything in D&D is Game system D&D", files added later too (design §4.2). */
function FolderRules() {
  const rules = useTagRules();
  const facets = useFacets();
  const remove = useTagRuleRemove();
  const busy = useBusy();
  const groupLabel = (id: string) => facets.data?.find((f) => f.id === id)?.label ?? id;
  const drop = (id: number, value: string, keepTags: boolean) =>
    settle(remove.mutateAsync({ id, keepTags }), {
      onSuccess: (n) =>
        toast({
          tone: "success",
          title: "Removed the folder rule",
          description: keepTags ? `${plural(n, "item")} keep “${value}” as your own tag.` : `“${value}” was taken off ${plural(n, "item")}.`,
        }),
      onError: failed("Couldn’t remove that rule"),
    });
  return (
    <section className="folder-rules" aria-labelledby="folder-rules-title">
      <h3 id="folder-rules-title">Folder rules</h3>
      <p className="muted">
        Everything in a folder gets a tag, files added later too. Add one from a folder’s right-click menu in the sidebar (Tag everything in this folder, or Tag by subfolder).
      </p>
      {rules.isLoading ? (
        <Loading />
      ) : !rules.data?.length ? (
        <p className="folder-rules__empty">No folder rules yet.</p>
      ) : (
        <ul className="folder-rules__list" role="list">
          {rules.data.map((r) => (
            <li key={r.id} className="folder-rules__row">
              <Folder size={14} aria-hidden className="folder-rules__icon" />
              <span className="folder-rules__folder" title={showPath(r.folder)}>
                {showPath(r.folder)}
              </span>
              <span className="folder-rules__tag">
                {groupLabel(r.facet)}: <strong>{r.value}</strong>
              </span>
              <span className="tag-group__meta">{plural(r.items, "item")}</span>
              <DropdownMenu
                align="end"
                trigger={<IconButton size="sm" label={`Remove the rule for ${r.folder}`} icon={<Trash2 size={14} />} disabled={busy || remove.isPending} title={busy ? BUSY_HINT : undefined} />}
                items={[
                  { label: "Remove the rule, keep its tags", onSelect: () => drop(r.id, r.value, true) },
                  { label: "Remove the rule and its tags", danger: true, onSelect: () => drop(r.id, r.value, false) },
                ]}
              />
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

const counts = (g: Facet) => (g.values ? `${plural(g.values, "tag")} · ${plural(g.items, "item")}` : "No tags yet");

function DerivedGroup({ group }: { group: Facet }) {
  return (
    <li className="tag-group">
      <div className="tag-group__row">
        <span className="tag-group__toggle" aria-disabled>
          <CalendarRange size={14} className="tag-group__chev" aria-hidden />
          <span className="tag-group__name">{group.label}</span>
          <span className="tag-group__meta">Worked out from the release year</span>
        </span>
        <span className="tag-group__meta">{group.items ? plural(group.items, "item") : ""}</span>
      </div>
    </li>
  );
}

function Group({ group }: { group: Facet }) {
  const busy = useBusy();
  const rename = useFacetRename();
  const remove = useFacetRemove();
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [label, setLabel] = useState(group.label);
  const [confirm, setConfirm] = useState(false);

  function save() {
    const next = label.trim();
    setEditing(false);
    if (!next || next === group.label) return setLabel(group.label);
    settle(rename.mutateAsync({ id: group.id, label: next }), { onError: (e) => (setLabel(group.label), failed("Couldn’t rename the group")(e)) });
  }

  return (
    <li className="tag-group">
      <div className="tag-group__row">
        {editing ? (
          <input
            className="tag-value__edit tag-group__rename"
            aria-label={`New name for ${group.label}`}
            value={label}
            autoFocus
            onChange={(e) => setLabel(e.target.value)}
            onBlur={save}
            onKeyDown={(e) => {
              if (e.key === "Enter") save();
              if (e.key === "Escape") {
                e.stopPropagation();
                setLabel(group.label);
                setEditing(false);
              }
            }}
          />
        ) : (
          <button type="button" className="tag-group__toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
            <ChevronRight size={14} className="tag-group__chev" aria-hidden />
            <span className="tag-group__name">{group.label}</span>
            <span className="tag-group__meta">{counts(group)}</span>
            {group.folderLevel && <span className="tag-group__meta">· used for folders</span>}
          </button>
        )}
        {confirm ? (
          <span className="backup__confirm">
            <span className="muted">{group.items ? `${plural(group.items, "item")} lose their ${group.label} tags.` : "Remove this group?"}</span>
            <Button size="sm" variant="ghost" onClick={() => setConfirm(false)}>
              Cancel
            </Button>
            <Button
              size="sm"
              variant="danger"
              loading={remove.isPending}
              onClick={() =>
                settle(remove.mutateAsync(group.id), {
                  onSuccess: () => toast({ title: `Removed “${group.label}”` }),
                  onError: failed("Couldn’t remove the group"),
                  onSettled: () => setConfirm(false),
                })
              }
            >
              Remove
            </Button>
          </span>
        ) : (
          <>
            <IconButton label={`Rename ${group.label}`} icon={<Pencil size={14} />} size="sm" disabled={busy} onClick={() => setEditing(true)} />
            <IconButton
              label={group.folderLevel ? `${group.label} is used for folders. Take it out of Folder structure to remove it.` : `Remove ${group.label}`}
              icon={<Trash2 size={14} />}
              size="sm"
              disabled={busy || group.folderLevel}
              onClick={() => setConfirm(true)}
            />
          </>
        )}
      </div>
      {open && <GroupValues group={group} />}
    </li>
  );
}

function GroupValues({ group }: { group: Facet }) {
  const [search, setSearch] = useState("");
  const values = useTagValues(group.id, search.trim(), 200);
  const list = values.data ?? [];
  return (
    <div className="tag-group__body">
      {(group.values > 8 || search) && (
        <TextField aria-label={`Find a ${group.label} tag`} placeholder="Find a tag…" value={search} onChange={(e) => setSearch(e.target.value)} />
      )}
      {values.isLoading ? (
        <Loading />
      ) : !list.length ? (
        <p className="muted">{search ? "No tags match." : "No tags in this group yet. Add them in the Details panel of an item."}</p>
      ) : (
        <ul className="tag-values" role="list">
          {list.map((v) => (
            <Value key={v.id} value={v} others={list.filter((o) => o.id !== v.id)} group={group} />
          ))}
        </ul>
      )}
      {list.length >= 200 && <p className="field__hint">Showing the 200 most used. Type to find others.</p>}
    </div>
  );
}

function Value({ value, others, group }: { value: TagValue; others: TagValue[]; group: Facet }) {
  const busy = useBusy();
  const rename = useNodeRename();
  const merge = useNodeMerge();
  const [mode, setMode] = useState<null | "rename" | "merge">(null);
  const [name, setName] = useState(value.name);
  const [into, setInto] = useState<number | "">("");

  function saveName() {
    const next = name.trim();
    setMode(null);
    if (!next || next === value.name) return setName(value.name);
    settle(rename.mutateAsync({ id: value.id, name: next }), { onError: (e) => (setName(value.name), failed("Couldn’t rename the tag")(e)) });
  }

  return (
    <li className="tag-value">
      {mode === "rename" ? (
        <input
          className="tag-value__edit"
          aria-label={`New name for ${value.name}`}
          value={name}
          autoFocus
          onChange={(e) => setName(e.target.value)}
          onBlur={saveName}
          onKeyDown={(e) => {
            if (e.key === "Enter") saveName();
            if (e.key === "Escape") {
              e.stopPropagation();
              setName(value.name);
              setMode(null);
            }
          }}
        />
      ) : (
        <span className="tag-value__name" data-selectable>
          {value.name}
        </span>
      )}
      <span className="tag-value__count">{value.count ? plural(value.count, "item") : ""}</span>
      {mode === "merge" ? (
        <>
          <select className="tag-value__merge" aria-label={`Merge ${value.name} into`} value={into} onChange={(e) => setInto(e.target.value ? Number(e.target.value) : "")} autoFocus>
            <option value="">Merge into…</option>
            {others.map((o) => (
              <option key={o.id} value={o.id}>
                {o.name}
              </option>
            ))}
          </select>
          <Button size="sm" variant="ghost" onClick={() => setMode(null)}>
            Cancel
          </Button>
          <Button
            size="sm"
            variant="primary"
            disabled={into === ""}
            loading={merge.isPending}
            onClick={() => {
              const target = others.find((o) => o.id === into);
              if (!target) return;
              settle(merge.mutateAsync({ id: value.id, intoId: target.id }), {
                  onSuccess: () => toast({ tone: "success", title: `“${value.name}” is now “${target.name}”`, description: `Archivist will read “${value.name}” as “${target.name}” from now on.` }),
                  onError: failed("Couldn’t merge the tags"),
                  onSettled: () => setMode(null),
                },);
            }}
          >
            Merge
          </Button>
        </>
      ) : (
        mode === null && (
          <>
            <IconButton label={`Rename ${value.name}`} icon={<Pencil size={13} />} size="sm" disabled={busy} onClick={() => setMode("rename")} />
            {others.length > 0 && (
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => setMode("merge")} aria-label={`Merge ${value.name} into another ${group.label} tag`}>
                Merge…
              </Button>
            )}
          </>
        )
      )}
    </li>
  );
}
