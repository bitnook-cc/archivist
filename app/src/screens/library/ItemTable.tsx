import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useCallback, useEffect, useRef, type MouseEvent } from "react";
import type { ItemSummary } from "../../api";
import { coverSeed, formatBadge, formatBytes, readingText, shownProgress, statusOf } from "../../lib/format";
import { useUI } from "../../state/store";
import { Badge, Cover, Truncate } from "../../ui";
import { ItemContextMenu } from "./ItemContextMenu";
import { useIsSelected, useListKeys, usePick } from "./useItemList";

const ROW_H = 40;

export function ItemTable({ items, onActivate, loadMoreNear, label }: { items: ItemSummary[]; onActivate: (i: ItemSummary) => void; loadMoreNear: (i: number) => void; label: string }) {
  const parentRef = useRef<HTMLDivElement>(null);
  const selectedUid = useUI((s) => s.selectedUid);
  const pick = usePick(items);
  const isSelected = useIsSelected();

  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => ROW_H,
    overscan: 12,
  });
  const vItems = virtualizer.getVirtualItems();
  const last = vItems[vItems.length - 1]?.index ?? 0;
  useEffect(() => loadMoreNear(last), [last, loadMoreNear]);

  const scrollTo = useCallback((i: number) => virtualizer.scrollToIndex(i, { align: "auto" }), [virtualizer]);
  const onKeyDown = useListKeys(items, 1, scrollTo, onActivate);

  return (
    <div className="table">
      <div className="table__head" aria-hidden>
        <span>Title</span>
        <span>Location</span>
        <span>Type</span>
        <span className="table__num">Year</span>
        <span>Status</span>
        <span className="table__num">Size</span>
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
            const it = items[v.index];
            return (
              <Row
                key={it.uid}
                item={it}
                top={v.start}
                odd={v.index % 2 === 1}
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

const Row = memo(function Row({
  item,
  top,
  odd,
  selected,
  onSelect,
  onActivate,
}: {
  item: ItemSummary;
  top: number;
  odd: boolean;
  selected: boolean;
  onSelect: (uid: string, e: MouseEvent) => void;
  onActivate: (i: ItemSummary) => void;
}) {
  const status = statusOf(item.status);
  const location = item.path.map((n) => n.name).join(" › ");
  const format = formatBadge(item.formats);
  return (
    <div
      id={`row-${item.uid}`}
      role="option"
      aria-selected={selected}
      className={["table__row", odd && "is-odd", selected && "is-selected"].filter(Boolean).join(" ")}
      style={{ transform: `translateY(${top}px)`, height: ROW_H }}
      onMouseDown={(e) => onSelect(item.uid, e)}
      onDoubleClick={() => onActivate(item)}
    >
      <span className="table__title">
        <Cover title={item.title} seed={coverSeed(item)} cover={item} size="sm" progress={shownProgress(item)} />
        <Truncate>{item.title}</Truncate>
      </span>
      <Truncate className="table__muted">{location || "—"}</Truncate>
      <span className={["table__type", "table__muted", format?.title && "is-noted"].filter(Boolean).join(" ")} title={format?.title ?? undefined}>
        {format?.label ?? "—"}
      </span>
      <span className="table__num table__muted">{item.fields.year ?? "—"}</span>
      <span>
        {item.missing ? <Badge tone="danger">Missing</Badge> : <Badge tone={status.tone}>{status.label}</Badge>}
        {item.onlineOnly && <span className="sr-only">, online only</span>}
        {readingText(item) && <span className="sr-only">, {readingText(item)}</span>}
      </span>
      <span className="table__num table__muted">{formatBytes(item.size)}</span>
    </div>
  );
});
