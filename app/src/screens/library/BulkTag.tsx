// Tagging many items at once (design §4.2): the selection bar's "Add tag…" and "Remove tag…",
// a folder's "Tag everything in this folder…", and "Tag by subfolder…" with its review table.
// Nothing is guessed from folders: the user says what a folder means, and checks it first.
import { FolderTree, Tags, X } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import type { Facet, SubfolderTag } from "../../api";
import { useFacets, useFoldersTag, useItemsTagAdd, useItemsTagRemove, useSelectionTags, useSubfolderTags, useTagValues } from "../../api/queries";
import { plural } from "../../lib/format";
import { BUSY_HINT, useBusy, useUI } from "../../state/store";
import { folderName, useTagging, type TaggingAsk } from "../../state/tagging";
import { Button, Dialog, Loading, Select, TextField, toast } from "../../ui";

/** Groups that can be tagged by hand: not derived (Decade), not used as folder levels. */
function useEditableGroups(): Facet[] {
  const facets = useFacets();
  return useMemo(() => (facets.data ?? []).filter((f) => !f.derived && !f.folderLevel), [facets.data]);
}

/** The group to start with: Game system where there is one (the usual reason to tag a folder), else the first. */
function firstGroup(groups: Facet[]) {
  return groups.find((g) => g.id === "game_system")?.id ?? groups[0]?.id ?? "";
}

/** The last request of `kind`, kept while its dialog fades out, and whether it is open now. */
function useLast<K extends TaggingAsk["kind"]>(ask: TaggingAsk | null, kinds: K[]) {
  const [last, setLast] = useState<Extract<TaggingAsk, { kind: K }> | null>(null);
  const open = !!ask && (kinds as string[]).includes(ask.kind);
  useEffect(() => {
    if (open) setLast(ask as Extract<TaggingAsk, { kind: K }>);
  }, [open, ask]);
  return { ask: open ? (ask as Extract<TaggingAsk, { kind: K }>) : last, open };
}

/** Mount once (LibraryScreen). */
export function BulkTagDialogs() {
  const ask = useTagging((s) => s.ask);
  const setAsk = useTagging((s) => s.setAsk);
  const close = () => setAsk(null);
  const add = useLast(ask, ["add", "folder"]);
  const remove = useLast(ask, ["remove"]);
  const subfolders = useLast(ask, ["subfolders"]);
  return (
    <>
      <AddTagDialog {...add} onClose={close} />
      <RemoveTagDialog {...remove} onClose={close} />
      <SubfolderDialog {...subfolders} onClose={close} />
    </>
  );
}

/** A value of `group`: the library's types for Type (a closed list), else free text with the values in use. */
function ValueField({
  group,
  value,
  onChange,
  label = "Tag",
  autoFocus,
  compact,
  listId: sharedList,
}: {
  group: string;
  value: string;
  onChange: (v: string) => void;
  label?: string;
  autoFocus?: boolean;
  compact?: boolean;
  /** A `ValueList` already on the page (many fields share one). */
  listId?: string;
}) {
  const types = useUI((s) => s.library?.types ?? []);
  const ownList = useId();
  const listId = sharedList ?? ownList;
  if (group === "type")
    return (
      <Select
        label={compact ? undefined : label}
        aria-label={compact ? label : undefined}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        options={[{ value: "", label: "Choose a type…" }, ...types.map((t) => ({ value: t, label: t }))]}
      />
    );
  return (
    <>
      <TextField
        label={compact ? undefined : label}
        aria-label={compact ? label : undefined}
        value={value}
        list={listId}
        autoFocus={autoFocus}
        data-autofocus={autoFocus || undefined}
        placeholder="Type or pick a value"
        onChange={(e) => onChange(e.target.value)}
      />
      {!sharedList && <ValueList id={listId} group={group} />}
    </>
  );
}

/** The values in use of `group`, offered while typing (the most used first). */
function ValueList({ id, group }: { id: string; group: string }) {
  const values = useTagValues(group && group !== "type" ? group : null, "", 200);
  return (
    <datalist id={id}>
      {(values.data ?? []).map((v) => (
        <option key={v.id} value={v.name} />
      ))}
    </datalist>
  );
}

function GroupField({ groups, value, onChange }: { groups: Facet[]; value: string; onChange: (v: string) => void }) {
  return <Select label="Tag group" value={value} onChange={(e) => onChange(e.target.value)} options={groups.map((g) => ({ value: g.id, label: g.label }))} />;
}

/** "Keep tagging new files here": the folder rule. */
function KeepBox({ keep, onChange, folder }: { keep: boolean; onChange: (v: boolean) => void; folder: string }) {
  return (
    <label className="bulk-tag__keep">
      <input type="checkbox" checked={keep} onChange={(e) => onChange(e.target.checked)} />
      <span>
        Keep tagging new files {folder ? <>in “{folderName(folder)}”</> : "added here"}
        <small>Files added later get the tag too. You can remove the rule in Settings › Tags.</small>
      </span>
    </label>
  );
}

function AddTagDialog({ ask, open, onClose }: { ask: Extract<TaggingAsk, { kind: "add" | "folder" }> | null; open: boolean; onClose: () => void }) {
  const groups = useEditableGroups();
  const busy = useBusy();
  const [group, setGroup] = useState("");
  const [value, setValue] = useState("");
  const [keep, setKeep] = useState(true);
  const addItems = useItemsTagAdd();
  const addFolder = useFoldersTag();
  useEffect(() => {
    if (!open) return;
    setGroup(firstGroup(groups));
    setValue("");
    setKeep(true);
    // Start fresh each time the dialog opens; groups load once.
  }, [open]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (open && !group && groups.length) setGroup(firstGroup(groups));
  }, [open, group, groups]);

  const label = groups.find((g) => g.id === group)?.label ?? "Tag";
  const pending = addItems.isPending || addFolder.isPending;
  const submit = () => {
    if (!ask || !value.trim() || !group) return;
    const fail = (e: unknown) => toast({ tone: "error", title: "Couldn’t add that tag", description: String(e) });
    if (ask.kind === "add")
      addItems.mutate(
        { uids: ask.uids, facet: group, name: value },
        {
          onSuccess: ({ tag, report }) => {
            toast({ tone: "success", title: `Tagged ${plural(report.items, "item")} “${tag.name}”` });
            onClose();
          },
          onError: fail,
        },
      );
    else
      addFolder.mutate(
        { facet: group, folders: [{ folder: ask.folder, value }], keep },
        {
          onSuccess: (r) => {
            toast({
              tone: "success",
              title: `Tagged ${plural(r.items, "item")} in “${folderName(ask.folder)}”`,
              description: keep ? "Files added to the folder later get the tag too." : undefined,
            });
            onClose();
          },
          onError: fail,
        },
      );
  };

  const title = ask?.kind === "folder" ? `Tag everything in “${folderName(ask.folder)}”` : ask ? `Tag ${plural(ask.uids.length, "item")}` : "";
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !o && onClose()}
      size="sm"
      icon={<Tags size={18} />}
      title={title}
      description={ask?.kind === "folder" ? ask.folder || undefined : undefined}
      footer={
        <>
          <Button variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" loading={pending} disabled={pending || busy || !value.trim() || !group} title={busy ? BUSY_HINT : undefined} onClick={submit}>
            Add tag
          </Button>
        </>
      }
    >
      <form
        className="bulk-tag"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <GroupField groups={groups} value={group} onChange={(g) => (setGroup(g), setValue(""))} />
        <ValueField group={group} value={value} onChange={setValue} label={label} autoFocus />
        {group === "type" && <p className="bulk-tag__note">Each item has one type: this replaces the type they have.</p>}
        {ask?.kind === "folder" && <KeepBox keep={keep} onChange={setKeep} folder={ask.folder} />}
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}

function RemoveTagDialog({ ask, open, onClose }: { ask: Extract<TaggingAsk, { kind: "remove" }> | null; open: boolean; onClose: () => void }) {
  const uids = ask?.uids ?? [];
  const tags = useSelectionTags(uids, open);
  const facets = useFacets();
  const remove = useItemsTagRemove();
  const busy = useBusy();
  const groupLabel = (id: string) => facets.data?.find((f) => f.id === id)?.label ?? id;
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !o && onClose()}
      size="sm"
      icon={<Tags size={18} />}
      title={`Remove tags from ${plural(uids.length, "item")}`}
      description="Removed tags stay removed, whatever the files or a look-up say later."
      footer={
        <Button variant="secondary" onClick={onClose}>
          Done
        </Button>
      }
    >
      {tags.isLoading ? (
        <Loading label="Collecting their tags…" />
      ) : !tags.data?.length ? (
        <p className="bulk-tag__note">These items have no tags.</p>
      ) : (
        <ul className="bulk-tag__list" role="list">
          {tags.data.map((t) => (
            <li key={t.id} className="bulk-tag__row">
              <span className="bulk-tag__group">{groupLabel(t.facet)}</span>
              <span className="bulk-tag__name">{t.name}</span>
              <span className="bulk-tag__count">{t.count === uids.length ? "all" : `${t.count} of ${uids.length}`}</span>
              <Button
                size="sm"
                variant="ghost"
                icon={<X size={13} />}
                disabled={busy || remove.isPending}
                title={busy ? BUSY_HINT : undefined}
                onClick={() =>
                  remove.mutate(
                    { uids, id: t.id },
                    {
                      onSuccess: (n) => toast({ title: `Removed “${t.name}” from ${plural(n, "item")}` }),
                      onError: (e) => toast({ tone: "error", title: "Couldn’t remove that tag", description: String(e) }),
                    },
                  )
                }
              >
                Remove
              </Button>
            </li>
          ))}
        </ul>
      )}
    </Dialog>
  );
}

interface Row extends SubfolderTag {
  include: boolean;
}

/**
 * "Tag by subfolder": pick a group, then review one row per folder directly inside: the
 * proposed value (editable), how many items it covers, and whether to include it.
 */
function SubfolderDialog({ ask, open, onClose }: { ask: Extract<TaggingAsk, { kind: "subfolders" }> | null; open: boolean; onClose: () => void }) {
  const groups = useEditableGroups();
  const busy = useBusy();
  const [group, setGroup] = useState("");
  const [keep, setKeep] = useState(true);
  const [rows, setRows] = useState<Row[]>([]);
  const proposed = useSubfolderTags(open && ask ? ask.folder : null, open ? group : null);
  const apply = useFoldersTag();

  useEffect(() => {
    if (!open) return;
    setGroup(firstGroup(groups));
    setKeep(true);
    setRows([]);
  }, [open]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (open && !group && groups.length) setGroup(firstGroup(groups));
  }, [open, group, groups]);
  useEffect(() => {
    // Names the library already knows start ticked; when some are known, the others (Backup,
    // Downloads) start unticked. The type list is closed: a name that is no type starts empty.
    // Closing disables the query: keep the rows while the dialog fades out.
    if (!proposed.data) return;
    const list = proposed.data;
    const someKnown = list.some((p) => p.known);
    setRows(list.map((p) => (group === "type" && !p.known ? { ...p, value: "", include: false } : { ...p, include: p.known || !someKnown })));
  }, [proposed.data, group, open]);

  const chosen = rows.filter((r) => r.include && r.value.trim());
  const items = chosen.reduce((n, r) => n + r.items, 0);
  const label = groups.find((g) => g.id === group)?.label ?? "Tag";
  const set = (i: number, patch: Partial<Row>) => setRows((rs) => rs.map((r, j) => (j === i ? { ...r, ...patch } : r)));
  const prefix = ask?.folder ? `${ask.folder}/` : "";
  const listId = useId();

  const submit = () => {
    if (!ask || !chosen.length) return;
    apply.mutate(
      { facet: group, folders: chosen.map((r) => ({ folder: r.folder, value: r.value.trim() })), keep },
      {
        onSuccess: (r) => {
          toast({
            tone: "success",
            title: `Tagged ${plural(r.items, "item")} in ${plural(chosen.length, "folder")}`,
            description: keep ? "Files added to these folders later get their tag too." : undefined,
          });
          onClose();
        },
        onError: (e) => toast({ tone: "error", title: "Couldn’t tag those folders", description: String(e) }),
      },
    );
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !o && onClose()}
      size="lg"
      icon={<FolderTree size={18} />}
      title={ask?.folder ? `Tag by subfolder in “${folderName(ask.folder)}”` : "Tag by subfolder"}
      description={`Each folder${ask?.folder ? ` in ${ask.folder}` : ""} gives everything inside it a tag, named after the folder. Check the names, fix or leave out any, then apply.`}
      footer={
        <>
          <span className="bulk-tag__summary">{chosen.length ? `${plural(chosen.length, "folder")}, ${plural(items, "item")}` : "Nothing chosen"}</span>
          <Button variant="secondary" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" loading={apply.isPending} disabled={apply.isPending || busy || !chosen.length} title={busy ? BUSY_HINT : undefined} onClick={submit}>
            Apply
          </Button>
        </>
      }
    >
      <div className="bulk-tag">
        <GroupField groups={groups} value={group} onChange={setGroup} />
        <ValueList id={listId} group={group} />
        {proposed.isLoading ? (
          <Loading label="Reading the folders…" />
        ) : proposed.isError ? (
          <p className="bulk-tag__note">{String(proposed.error)}</p>
        ) : !rows.length ? (
          <p className="bulk-tag__note">There are no folders with items in here.</p>
        ) : (
          <>
            <div className="bulk-tag__tools">
              <button type="button" className="link" onClick={() => setRows((rs) => rs.map((r) => ({ ...r, include: true })))}>
                Include all
              </button>
              <button type="button" className="link" onClick={() => setRows((rs) => rs.map((r) => ({ ...r, include: false })))}>
                Include none
              </button>
            </div>
            <table className="bulk-tag__table">
              <thead>
                <tr>
                  <th scope="col" className="bulk-tag__check">
                    <span className="sr-only">Include</span>
                  </th>
                  <th scope="col">Folder</th>
                  <th scope="col">{label}</th>
                  <th scope="col" className="bulk-tag__num">
                    Items
                  </th>
                </tr>
              </thead>
              <tbody>
                {rows.map((r, i) => {
                  const name = r.folder.slice(prefix.length);
                  return (
                    <tr key={r.folder} className={r.include ? undefined : "is-off"}>
                      <td className="bulk-tag__check">
                        <input type="checkbox" aria-label={`Include ${name}`} checked={r.include} onChange={(e) => set(i, { include: e.target.checked })} />
                      </td>
                      <td className="bulk-tag__folder" title={r.folder}>
                        {name}
                      </td>
                      <td className="bulk-tag__value">
                        <ValueField compact listId={listId} group={group} label={`${label} for ${name}`} value={r.value} onChange={(v) => set(i, { value: v, include: r.include || !!v.trim() })} />
                        <span className="bulk-tag__new">{!r.known && r.value.trim() && group !== "type" ? "new" : ""}</span>
                      </td>
                      <td className="bulk-tag__num">{r.items.toLocaleString()}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </>
        )}
        <KeepBox keep={keep} onChange={setKeep} folder="" />
      </div>
    </Dialog>
  );
}
