// A PDF's bookmarks (from the PDF helper, `reader_outline`) as the contents panel shows them:
// nested by depth, and which entry the page on screen belongs to. Pure, so tested without a book.
import type { OutlineItem } from "../../api";

/** One entry of the contents panel, with the entries under it. */
export interface OutlineNode {
  /** Position in the flat list (a stable key, and what `currentEntry` answers). */
  index: number;
  title: string;
  page: number | null;
  children: OutlineNode[];
}

/**
 * Nest the flat bookmark list by depth. A depth that jumps (0 then 3) nests one level under the
 * entry before it; a list starting deeper than 0 starts at the top.
 */
export function outlineTree(items: readonly OutlineItem[]): OutlineNode[] {
  const root: OutlineNode[] = [];
  const stack: { depth: number; node: OutlineNode }[] = [];
  items.forEach((item, index) => {
    const node: OutlineNode = { index, title: item.title, page: item.page, children: [] };
    while (stack.length && stack[stack.length - 1].depth >= item.depth) stack.pop();
    const parent = stack[stack.length - 1];
    (parent ? parent.node.children : root).push(node);
    stack.push({ depth: item.depth, node });
  });
  return root;
}

/** The entry the page belongs to: the last one (in document order) pointing at it or before it. */
export function currentEntry(items: readonly OutlineItem[], page: number): number | null {
  let best: number | null = null;
  let bestPage = -1;
  items.forEach((item, i) => {
    if (item.page != null && item.page <= page && item.page >= bestPage) {
      best = i;
      bestPage = item.page;
    }
  });
  return best;
}
