import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import type { ItemSummary } from "../../api";
import { coverSeed, formatBadge, itemSubtitle, readingText, shownProgress } from "../../lib/format";
import { useUI } from "../../state/store";
import { Cover, Truncate } from "../../ui";
import { ItemContextMenu } from "./ItemContextMenu";
import { useIsSelected, useListKeys, usePick } from "./useItemList";

const PAD = 24;
const GAP = 18;
const MIN_CARD = 132;
const TEXT_H = 46;

export function ItemGrid({ items, onActivate, loadMoreNear, label }: { items: ItemSummary[]; onActivate: (i: ItemSummary) => void; loadMoreNear: (i: number) => void; label: string }) {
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
  const rows = Math.ceil(items.length / cols);

  const virtualizer = useVirtualizer({
    count: rows,
    getScrollElement: () => parentRef.current,
    estimateSize: () => rowH,
    overscan: 4,
    paddingStart: PAD,
    paddingEnd: PAD,
  });

  useEffect(() => {
    virtualizer.measure();
  }, [rowH, cols, virtualizer]);

  const vRows = virtualizer.getVirtualItems();
  const lastRow = vRows[vRows.length - 1]?.index ?? 0;
  useEffect(() => {
    loadMoreNear((lastRow + 1) * cols);
  }, [lastRow, cols, loadMoreNear]);

  const scrollTo = useCallback((index: number) => virtualizer.scrollToIndex(Math.floor(index / cols), { align: "auto" }), [virtualizer, cols]);
  const onKeyDown = useListKeys(items, cols, scrollTo, onActivate);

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
          const start = row.index * cols;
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
              {items.slice(start, start + cols).map((it) => (
                <GridCard key={it.uid} item={it} selected={isSelected(it.uid)} onSelect={pick} onActivate={onActivate} />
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
  selected,
  onSelect,
  onActivate,
}: {
  item: ItemSummary;
  selected: boolean;
  onSelect: (uid: string, e: MouseEvent) => void;
  onActivate: (i: ItemSummary) => void;
}) {
  const subtitle = itemSubtitle(item);
  const format = formatBadge(item.formats);
  return (
    <div
      id={`item-${item.uid}`}
      role="option"
      aria-selected={selected}
      className={["grid-card", selected && "is-selected"].filter(Boolean).join(" ")}
      onMouseDown={(e) => onSelect(item.uid, e)}
      onDoubleClick={() => onActivate(item)}
    >
      <div className="grid-card__cover">
        <Cover
          title={item.title}
          seed={coverSeed(item)}
          cover={item}
          badge={item.fields.volume ? `#${item.fields.volume}` : undefined}
          format={format}
          progress={shownProgress(item)}
        />
        {item.status === "proposed" && <span className="grid-card__flag grid-card__flag--review" title="Needs review" />}
        {item.missing && <span className="grid-card__flag grid-card__flag--missing" title="File missing" />}
      </div>
      <div className="grid-card__text">
        <Truncate className="grid-card__title">{item.title}</Truncate>
        {format && <span className="sr-only">{format.label}</span>}
        {item.onlineOnly && <span className="sr-only">Online only</span>}
        {readingText(item) && <span className="sr-only">{readingText(item)}</span>}
        {subtitle && <Truncate className="grid-card__sub">{subtitle}</Truncate>}
      </div>
    </div>
  );
});
