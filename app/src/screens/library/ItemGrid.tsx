import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import type { ItemSummary } from "../../api";
import { coverBadge, coverSeed, itemLabel, numberBadge, readingText, shownProgress } from "../../lib/format";
import { useUI } from "../../state/store";
import { Cover, Truncate } from "../../ui";
import type { ListContext } from "./columns";
import { ItemContextMenu } from "./ItemContextMenu";
import { ReadMark } from "./ReadMark";
import type { Group } from "./SeasonHead";
import { gridRows, useIsSelected, useListKeys, usePick } from "./useItemList";

const PAD = 24;
const GAP = 18;
const MIN_CARD = 132;
const TEXT_H = 46;
const HEAD_H = 52;

export interface ItemListProps {
  items: ItemSummary[];
  context: ListContext;
  onActivate: (i: ItemSummary) => void;
  loadMoreNear: (i: number) => void;
  label: string;
  /** Headings between the items (a show's seasons). */
  groups?: Group[];
}

export function ItemGrid({ items, context, onActivate, loadMoreNear, label, groups }: ItemListProps) {
  const parentRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const selectedUid = useUI((s) => s.selectedUid);
  const select = useUI((s) => s.select);
  const pick = usePick(items);
  const isSelected = useIsSelected();

  useLayoutEffect(() => {
    const el = parentRef.current;
    if (!el) return;
    setWidth(el.clientWidth);
    const ro = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const inner = Math.max(0, width - PAD * 2);
  const cols = Math.max(1, Math.floor((inner + GAP) / (MIN_CARD + GAP)));
  const cardW = cols > 0 ? (inner - GAP * (cols - 1)) / cols : MIN_CARD;
  const rowH = Math.round(cardW * 1.5 + TEXT_H + GAP);
  const starts = useMemo(() => groups?.map((g) => g.start), [groups]);
  /** Rows of items, with the headings before the first row of their group. */
  const rows = useMemo(() => {
    const heads = new Map((groups ?? []).map((g) => [g.start, g]));
    return gridRows(items.length, cols, starts).flatMap(([start, end]) => {
      const row = { key: `row-${start}`, start, end, head: null as Group | null };
      const head = heads.get(start);
      return head ? [{ key: `head-${head.key}`, start, end: start, head }, row] : [row];
    });
  }, [items.length, cols, starts, groups]);

  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parentRef.current,
    estimateSize: (i) => (rows[i]?.head ? HEAD_H : rowH),
    overscan: 4,
    paddingStart: PAD,
    paddingEnd: PAD,
  });

  useEffect(() => {
    virtualizer.measure();
  }, [rowH, cols, rows, virtualizer]);

  const vRows = virtualizer.getVirtualItems();
  const lastShown = rows[vRows[vRows.length - 1]?.index ?? 0]?.end ?? 0;
  useEffect(() => {
    loadMoreNear(lastShown);
  }, [lastShown, loadMoreNear]);

  const scrollTo = useCallback(
    (index: number) => {
      const at = rows.findIndex((r) => index >= r.start && index < r.end);
      if (at >= 0) virtualizer.scrollToIndex(at, { align: "auto" });
    },
    [virtualizer, rows],
  );
  const onKeyDown = useListKeys(items, cols, scrollTo, onActivate, starts);

  return (
    <ItemContextMenu items={items} onActivate={onActivate}>
    <div
      ref={parentRef}
      className="grid-scroll"
      role="listbox"
      aria-label={label}
      aria-activedescendant={selectedUid ? `item-${selectedUid}` : undefined}
      tabIndex={0}
      onKeyDown={onKeyDown}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) select(null);
      }}
    >
      <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
        {vRows.map((row) => {
          const { start, end, head } = rows[row.index] ?? { start: 0, end: 0, head: null };
          if (head)
            return (
              <div key={row.key} className="grid-head" style={{ transform: `translateY(${row.start}px)`, height: HEAD_H, padding: `0 ${PAD}px` }}>
                {head.head}
              </div>
            );
          return (
            <div
              key={row.key}
              className="grid-row"
              style={{
                transform: `translateY(${row.start}px)`,
                gridTemplateColumns: `repeat(${cols}, ${cardW}px)`,
                gap: GAP,
                paddingLeft: PAD,
                height: rowH - GAP,
              }}
            >
              {items.slice(start, end).map((it) => (
                <GridCard key={it.uid} item={it} context={context} selected={isSelected(it.uid)} onSelect={pick} onActivate={onActivate} />
              ))}
            </div>
          );
        })}
      </div>
    </div>
    </ItemContextMenu>
  );
}

const GridCard = memo(function GridCard({
  item,
  context,
  selected,
  onSelect,
  onActivate,
}: {
  item: ItemSummary;
  context: ListContext;
  selected: boolean;
  onSelect: (uid: string, e: MouseEvent) => void;
  onActivate: (i: ItemSummary) => void;
}) {
  const { title, subtitle } = itemLabel(item, context.kind, context.inShow);
  const format = coverBadge(item);
  return (
    <div
      id={`item-${item.uid}`}
      role="option"
      aria-selected={selected}
      className={["grid-card", selected && "is-selected"].filter(Boolean).join(" ")}
      // The right button is for the menu, which keeps several selected items selected.
      onMouseDown={(e) => e.button !== 2 && onSelect(item.uid, e)}
      onDoubleClick={() => onActivate(item)}
    >
      <div className="grid-card__cover">
        <Cover
          title={item.title}
          seed={coverSeed(item)}
          cover={item}
          badge={numberBadge(item)}
          format={format}
          progress={shownProgress(item)}
        />
        <span className="grid-card__marks">
          {item.missing && <span className="grid-card__flag grid-card__flag--missing" title="File missing" />}
          {item.status === "proposed" && context.organize && <span className="grid-card__flag grid-card__flag--review" title="Needs review" />}
          <ReadMark item={item} />
        </span>
      </div>
      <div className="grid-card__text">
        <Truncate className="grid-card__title">{title}</Truncate>
        {format && <span className="sr-only">{format.label}</span>}
        {item.onlineOnly && <span className="sr-only">Online only</span>}
        {readingText(item) && <span className="sr-only">{readingText(item)}</span>}
        {subtitle && <Truncate className="grid-card__sub">{subtitle}</Truncate>}
      </div>
    </div>
  );
});
