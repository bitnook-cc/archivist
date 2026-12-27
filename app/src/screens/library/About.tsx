// The Details panel's "About" section: details (one value per item) and tags grouped by their
// group ("Genre", "Writer"), editable inline.
import { Plus, Sparkles, X } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { Facet, Item, ItemTag } from "../../api";
import { useFacets, useItemTagAdd, useItemTagRemove, useProviders, useTagValues } from "../../api/queries";
import { detailRows, formatBadge, tagSourceLabel } from "../../lib/format";
import { BUSY_HINT, useBusy, useUI } from "../../state/store";
import { DropdownMenu, toast } from "../../ui";
import { useDebounced } from "./useItemList";

export function About({ item }: { item: Item }) {
  const library = useUI((s) => s.library);
  const facets = useFacets();
  const lookups = useProviders(false);
  const busy = useBusy();
  const [adding, setAdding] = useState<string | null>(null);
  const names = useMemo(() => Object.fromEntries((lookups.data?.lookups ?? []).map((l) => [l.id, l.name])), [lookups.data]);

  // Groups in the library's order; groups only known from the item's tags go last.
  const groups: Facet[] = useMemo(() => {
    const list = (facets.data ?? []).filter((f) => !f.derived);
    for (const t of item.tags ?? [])
      if (!list.some((f) => f.id === t.facet)) list.push({ id: t.facet, label: t.facet.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase()), values: 0, items: 0, folderLevel: false, derived: false });
    return list;
  }, [facets.data, item.tags]);
  const byGroup = (id: string) => (item.tags ?? []).filter((t) => t.facet === id);
  const shown = groups.filter((g) => byGroup(g.id).length > 0 || adding === g.id);
  const empty = groups.filter((g) => byGroup(g.id).length === 0 && adding !== g.id);
  const skip = [...(library?.levels ?? []), ...groups.map((g) => g.id)];
  const details: { key: string; label: string; value: string; title?: string }[] = detailRows(item.details, skip, library?.kind);
  // What the files are ("CBZ · PDF"), after the details the files told us.
  const types = formatBadge(item.formats, 9);
  if (types) details.push({ key: "filetype", label: "File type", value: types.label, title: types.title ?? undefined });

  if (!details.length && !groups.length) return null;
  return (
    <section className="insp__section about" aria-label="About">
      <h3>About</h3>
      {details.length > 0 && (
        <dl className="insp__fields">
          {details.map((d) => (
            <div key={d.key}>
              <dt>{d.label}</dt>
              <dd data-selectable title={d.title}>
                {d.value}
              </dd>
            </div>
          ))}
        </dl>
      )}
      {shown.map((g) => (
        <TagGroup key={g.id} uid={item.uid} group={g} tags={byGroup(g.id)} names={names} busy={busy} startOpen={adding === g.id} onDone={() => setAdding(null)} />
      ))}
      {empty.length > 0 && (
        <DropdownMenu
          align="start"
          trigger={
            <button type="button" className="link about__add-group" disabled={busy} title={busy ? BUSY_HINT : undefined}>
              <Plus size={13} aria-hidden /> Add tags…
            </button>
          }
          items={[{ heading: "Add a tag to" }, ...empty.map((g) => ({ label: g.label, onSelect: () => setAdding(g.id) }))]}
        />
      )}
    </section>
  );
}

function TagGroup({
  uid,
  group,
  tags,
  names,
  busy,
  startOpen,
  onDone,
}: {
  uid: string;
  group: Facet;
  tags: ItemTag[];
  names: Record<string, string>;
  busy: boolean;
  startOpen: boolean;
  onDone: () => void;
}) {
  const toggleFilter = useUI((s) => s.toggleFilter);
  const remove = useItemTagRemove();
  const headingId = useId();
  return (
    <div className="about__group" role="group" aria-labelledby={headingId}>
      <h4 id={headingId} className="about__heading">{group.label}</h4>
      <div className="insp__tags">
        {tags.map((t) => {
          const from = tagSourceLabel(t.source, names);
          const lookup = t.source.startsWith("provider:");
          return (
            <span key={t.id} className={["tag-chip", lookup && "tag-chip--lookup"].filter(Boolean).join(" ")} title={from}>
              <button
                type="button"
                className="tag-chip__name"
                onClick={() => toggleFilter({ key: `t:${t.id}`, label: t.name, facet: group.id, facetLabel: group.label })}
                aria-label={`${t.name} (${from}). Show items with this tag`}
              >
                {lookup && <Sparkles size={10} aria-hidden className="tag-chip__icon" />}
                <span className="tag-chip__text">{t.name}</span>
              </button>
              <button
                type="button"
                className="tag-chip__remove"
                aria-label={`Remove ${t.name}`}
                disabled={busy || remove.isPending}
                title={busy ? BUSY_HINT : `Remove ${t.name}`}
                onClick={() =>
                  remove.mutate(
                    { uid, id: t.id },
                    {
                      onSuccess: () => toast({ title: `Removed “${t.name}”` }),
                      onError: (e) => toast({ tone: "error", title: "Couldn’t remove that tag", description: String(e) }),
                    },
                  )
                }
              >
                <X size={11} />
              </button>
            </span>
          );
        })}
        <TagAdder uid={uid} group={group} have={tags} busy={busy} startOpen={startOpen} onDone={onDone} />
      </div>
    </div>
  );
}

/** "+ Add" that becomes a small input with type-ahead over the group's existing values. */
export function TagAdder({ uid, group, have, busy, startOpen, onDone }: { uid: string; group: Facet; have: ItemTag[]; busy: boolean; startOpen?: boolean; onDone?: () => void }) {
  const [open, setOpen] = useState(!!startOpen);
  const [text, setText] = useState("");
  const [hi, setHi] = useState(-1);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const search = useDebounced(text.trim(), 120);
  const values = useTagValues(open ? group.id : null, search, 8);
  const add = useItemTagAdd();
  const options = (values.data ?? []).filter((v) => !have.some((t) => t.id === v.id)).slice(0, 6);
  // The first suggestion that starts with what was typed is picked by Enter, unless another is chosen.
  const typed = text.trim().toLowerCase();
  const active = hi >= 0 ? hi : typed && options[0]?.name.toLowerCase().startsWith(typed) ? 0 : -1;

  useEffect(() => {
    if (open) input.current?.focus();
  }, [open]);

  const close = () => {
    setOpen(false);
    setText("");
    onDone?.();
  };
  const submit = (name: string) => {
    const clean = name.trim();
    if (!clean) return close();
    add.mutate(
      { uid, facet: group.id, name: clean },
      {
        onSuccess: () => {
          setText("");
          input.current?.focus();
        },
        onError: (e) => toast({ tone: "error", title: "Couldn’t add that tag", description: String(e) }),
      },
    );
  };
  const onKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowDown" && options.length) {
      e.preventDefault();
      setHi((active + 1) % options.length);
    } else if (e.key === "ArrowUp" && options.length) {
      e.preventDefault();
      setHi(active <= 0 ? options.length - 1 : active - 1);
    } else if (e.key === "Enter") {
      e.preventDefault();
      submit(active >= 0 && options[active] ? options[active].name : text);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  };

  if (!open)
    return (
      <button
        type="button"
        className="tag-add"
        onClick={() => setOpen(true)}
        disabled={busy}
        title={busy ? BUSY_HINT : `Add a ${group.label.toLowerCase()} tag`}
        aria-label={`Add a tag to ${group.label}`}
      >
        <Plus size={12} aria-hidden />
        <span>Add</span>
      </button>
    );
  return (
    <span className="tag-input">
      <input
        ref={input}
        className="tag-input__field"
        value={text}
        placeholder={`Add ${group.label.toLowerCase()}…`}
        aria-label={`Add a tag to ${group.label}`}
        role="combobox"
        aria-expanded={options.length > 0}
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={active >= 0 ? `${listId}-${active}` : undefined}
        disabled={add.isPending}
        onChange={(e) => {
          setText(e.target.value);
          setHi(-1);
        }}
        onKeyDown={onKey}
        onBlur={() => !add.isPending && close()}
      />
      {options.length > 0 && (
        <ul className="tag-input__list" role="listbox" id={listId}>
          {options.map((o, i) => (
            <li
              key={o.id}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={i === active}
              className={["tag-input__option", i === active && "is-active"].filter(Boolean).join(" ")}
              // Keep focus in the input so blur doesn't close the list before the click.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => submit(o.name)}
            >
              <span>{o.name}</span>
              {o.count > 0 && <span className="tag-input__count">{o.count.toLocaleString()}</span>}
            </li>
          ))}
        </ul>
      )}
    </span>
  );
}
