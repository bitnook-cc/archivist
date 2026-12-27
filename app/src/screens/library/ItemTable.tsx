import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp } from "lucide-react";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import type { ItemSummary } from "../../api";
import { coverSeed, shownProgress } from "../../lib/format";
import { useUI } from "../../state/store";
import { Badge, Cover } from "../../ui";
import { columnsFor, type Column, type ListContext } from "./columns";
import { ItemContextMenu } from "./ItemContextMenu";
import type { ItemListProps } from "./ItemGrid";
import type { Group } from "./SeasonHead";
import { useIsSelected, useListKeys, usePick } from "./useItemList";

const ROW_H = 40;
const HEAD_H = 52;

export function ItemTable({ items, context, onActivate, loadMoreNear, label, groups }: ItemListProps) {
  const parentRef = useRef<HTMLDivElement>(null);
  const selectedUid = useUI((s) => s.selectedUid);
  const pick = usePick(items);
  const isSelected = useIsSelected();
  // 0 until measured: everything shows.
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const el = parentRef.current;
    if (!el) return;
    setWidth(el.clientWidth);
    const ro = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const columns = useMemo(() => columnsFor(context).filter((c) => !width || width >= (c.from ?? 0)), [context, width]);
  const template = columns.map((c) => c.width).join(" ");

  /** Items by index, with the headings before the first one of their group. */
  const rows = useMemo(() => {
    const heads = new Map((groups ?? []).map((g) => [g.start, g]));
    return items.flatMap((_, index): { index: number; head: Group | null }[] => {
      const head = heads.get(index);
      return head ? [{ index, head }, { index, head: null }] : [{ index, head: null }];
    });
  }, [items, groups]);

  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parentRef.current,
    estimateSize: (i) => (rows[i]?.head ? HEAD_H : ROW_H),
    overscan: 12,
  });
  useEffect(() => virtualizer.measure(), [rows, virtualizer]);
  const vItems = virtualizer.getVirtualItems();
  const last = rows[vItems[vItems.length - 1]?.index ?? 0]?.index ?? 0;
  useEffect(() => loadMoreNear(last), [last, loadMoreNear]);

  const scrollTo = useCallback((i: number) => virtualizer.scrollToIndex(rows.findIndex((r) => r.index === i && !r.head), { align: "auto" }), [virtualizer, rows]);
  const onKeyDown = useListKeys(items, 1, scrollTo, onActivate);

  return (
    <div className="table">
      <div className="table__head" style={{ gridTemplateColumns: template }}>
        {columns.map((c) => (
          <Heading key={c.id} column={c} sortable={!context.inShow} />
        ))}
      </div>
      <ItemContextMenu items={items} onActivate={onActivate}>
        <div
          ref={parentRef}
          className="table__scroll"
          role="listbox"
          aria-label={label}
          tabIndex={0}
          aria-activedescendant={selectedUid ? `row-${selectedUid}` : undefined}
          onKeyDown={onKeyDown}
        >
          <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
            {vItems.map((v) => {
              const row = rows[v.index];
              if (!row) return null;
              if (row.head)
                return (
                  <div key={`head-${row.head.key}`} className="table__group" style={{ transform: `translateY(${v.start}px)`, height: HEAD_H }}>
                    {row.head.head}
                  </div>
                );
              const it = items[row.index];
              return (
                <Row
                  key={it.uid}
                  item={it}
                  context={context}
                  columns={columns}
                  template={template}
                  top={v.start}
                  odd={row.index % 2 === 1}
                  selected={isSelected(it.uid)}
                  onSelect={pick}
                  onActivate={onActivate}
                />
              );
            })}
          </div>
        </div>
      </ItemContextMenu>
    </div>
  );
}

/** A column's heading; clicking it sorts by it, clicking again turns the order round. */
function Heading({ column, sortable }: { column: Column; sortable: boolean }) {
  const sort = useUI((s) => s.sort);
  const setSort = useUI((s) => s.setSort);
  const recent = useUI((s) => s.view.kind === "list" && s.view.list === "recent");
  const by = column.sort;
  if (!by || !sortable || recent) return <span className={column.num ? "table__num" : undefined}>{column.label}</span>;
  const sorted = sort.by === by;
  // Titles go up from A; everything else starts with the newest or the largest.
  const up = by === "title" ? !sort.reverse : sort.reverse;
  return (
    <span className={column.num ? "table__num" : undefined}>
      <button
        type="button"
        className={["table__sort", sorted && "is-sorted"].filter(Boolean).join(" ")}
        aria-label={`Sort by ${column.label.toLowerCase()}${sorted ? `, sorted ${up ? "ascending" : "descending"}` : ""}`}
        onClick={() => setSort({ by, reverse: sorted ? !sort.reverse : false })}
      >
        {column.label}
        {sorted && (up ? <ArrowUp size={12} aria-hidden /> : <ArrowDown size={12} aria-hidden />)}
      </button>
    </span>
  );
}

const Row = memo(function Row({
  item,
  context,
  columns,
  template,
  top,
  odd,
  selected,
  onSelect,
  onActivate,
}: {
  item: ItemSummary;
  context: ListContext;
  columns: Column[];
  template: string;
  top: number;
  odd: boolean;
  selected: boolean;
  onSelect: (uid: string, e: MouseEvent) => void;
  onActivate: (i: ItemSummary) => void;
}) {
  const [first, ...rest] = columns;
  return (
    <div
      id={`row-${item.uid}`}
      role="option"
      aria-selected={selected}
      className={["table__row", odd && "is-odd", selected && "is-selected"].filter(Boolean).join(" ")}
      style={{ transform: `translateY(${top}px)`, height: ROW_H, gridTemplateColumns: template }}
      // The right button is for the menu, which keeps several selected items selected.
      onMouseDown={(e) => e.button !== 2 && onSelect(item.uid, e)}
      onDoubleClick={() => onActivate(item)}
    >
      <span className="table__title">
        <Cover title={item.title} seed={coverSeed(item)} cover={item} size="sm" progress={shownProgress(item)} />
        {first.render(item, context)}
        {/* The status column says so, where there is one. */}
        {item.missing && !columns.some((c) => c.id === "status") && <Badge tone="danger">Missing</Badge>}
        {item.onlineOnly && <span className="sr-only">Online only</span>}
      </span>
      {rest.map((c) => (
        <span key={c.id} className={c.num ? "table__num" : undefined}>
          {c.render(item, context)}
        </span>
      ))}
    </div>
  );
});
