import { BookOpen, FolderSearch, Trash2 } from "lucide-react";
import type { ReactElement } from "react";
import { api, type FileEntry, type ItemSummary } from "../../api";
import { ContextMenu, toast, type MenuEntry } from "../../ui";
import { askRemoveMissing } from "./RemoveMissing";

/** The file "Show in folder" shows for an item: its preferred file if it is on disk, else any that is. */
export function fileToShow(files: FileEntry[]): FileEntry | undefined {
  const here = files.filter((f) => f.state !== "missing");
  return here.find((f) => f.preferred) ?? here.find((f) => f.role === "main") ?? here[0];
}

/** Open the folder that holds the item's file, with the file selected. */
export async function showItemInFolder(uid: string) {
  try {
    const item = await api.itemGet(uid);
    const file = fileToShow(item.files);
    if (!file) {
      toast({ title: "This item’s files can’t be found", description: "They may have been moved or deleted. Scan the library to find them again." });
      return;
    }
    await api.revealPath(file.path);
  } catch (e) {
    toast({ tone: "error", title: "Couldn’t show the file", description: String(e) });
  }
}

/**
 * Right-click on an item of the grid or the list: Open, and Show in folder. The item is found
 * from the element clicked (`id="item-<uid>"` in the grid, `row-<uid>` in the list).
 */
export function ItemContextMenu({ items, onActivate, children }: { items: ItemSummary[]; onActivate: (item: ItemSummary) => void; children: ReactElement }) {
  return (
    <ContextMenu
      entriesFor={(target) => {
        const id = target.closest<HTMLElement>('[role="option"][id]')?.id ?? "";
        const uid = id.replace(/^(item|row)-/, "");
        const item = uid ? items.find((i) => i.uid === uid) : undefined;
        if (!item) return null;
        const entries: MenuEntry[] = [
          { label: "Open", icon: <BookOpen size={15} />, onSelect: () => onActivate(item) },
          { label: "Show in folder", icon: <FolderSearch size={15} />, onSelect: () => void showItemInFolder(item.uid) },
        ];
        // Gone from disk: Archivist can forget it.
        if (item.missing)
          entries.push("separator", {
            label: "Remove from library…",
            icon: <Trash2 size={15} />,
            danger: true,
            onSelect: () => askRemoveMissing({ uids: [item.uid], count: 1, title: item.title }),
          });
        return entries;
      }}
    >
      {children}
    </ContextMenu>
  );
}
