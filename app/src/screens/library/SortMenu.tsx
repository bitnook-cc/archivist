import { ArrowDownUp, Check } from "lucide-react";
import type { ItemSort } from "../../api";
import { useUI } from "../../state/store";
import { DropdownMenu, IconButton, type MenuEntry } from "../../ui";

const LABELS: Record<ItemSort, string> = { title: "Title", added: "Date added", size: "Size", year: "Year", aired: "First aired" };
/** The two directions of each, the natural one first. */
const DIRECTIONS: Record<ItemSort, [string, string]> = {
  title: ["A to Z", "Z to A"],
  added: ["Newest first", "Oldest first"],
  size: ["Largest first", "Smallest first"],
  year: ["Newest first", "Oldest first"],
  aired: ["Newest first", "Oldest first"],
};

export const sortsFor = (kind: string): ItemSort[] => (kind === "tv" ? ["title", "aired", "added", "size"] : ["title", "year", "added", "size"]);

/** "Sort by": what the list is sorted by, and which way round. */
export function SortMenu({ kind }: { kind: string }) {
  const sort = useUI((s) => s.sort);
  const setSort = useUI((s) => s.setSort);
  const tick = (on: boolean) => (on ? <Check size={15} /> : <span style={{ width: 15 }} />);
  const items: MenuEntry[] = [
    { heading: "Sort by" },
    ...sortsFor(kind).map((by) => ({ label: LABELS[by], icon: tick(sort.by === by), onSelect: () => setSort({ by, reverse: by === sort.by && sort.reverse }) })),
    "separator",
    ...DIRECTIONS[sort.by].map((label, i) => ({ label, icon: tick(sort.reverse === (i === 1)), onSelect: () => setSort({ by: sort.by, reverse: i === 1 }) })),
  ];
  const label = `Sorted by ${LABELS[sort.by].toLowerCase()}, ${DIRECTIONS[sort.by][sort.reverse ? 1 : 0]}`;
  return <DropdownMenu align="end" trigger={<IconButton label={label} icon={<ArrowDownUp size={16} />} />} items={items} />;
}
