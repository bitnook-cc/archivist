import { FolderSearch, Tag, Trash2 } from "lucide-react";
import type { ReactElement } from "react";
import { api, type FileEntry, type ItemSummary, type ReadingStatus } from "../../api";
import { plural, readingWords } from "../../lib/format";
import { markReading } from "../../state/reader";
import { useUI } from "../../state/store";
import { askTagging } from "../../state/tagging";
import { ContextMenu, toast, type MenuEntry } from "../../ui";
import { openAction } from "./openItem";
import { areVideos, markEntries } from "./ReadMark";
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
 * Right-click on an item of the grid or the list: open it, mark it as read or watched, tag it, show
 * it in its folder. On one of several selected items it acts on all of them. The item is found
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
        const { selection, select } = useUI.getState();
        const many = selection.length > 1 && selection.includes(uid) ? selection : null;
        if (!many) select(uid);
        const uids = many ?? [uid];
        const chosen = many ? items.filter((i) => many.includes(i.uid)) : [item];
        const video = areVideos(chosen, false);
        const mark = (reading: ReadingStatus) => void markReading({ uids }, reading, many ? plural(many.length, "item") : `“${item.title}”`, readingWords(video)[reading]);
        const entries: MenuEntry[] = [];
        if (many) entries.push({ heading: `${plural(many.length, "item")} selected` });
        else {
          const open = openAction(item);
          entries.push(
            { label: open.label, icon: open.icon, onSelect: () => onActivate(item) },
            { label: "Show in folder", icon: <FolderSearch size={15} />, onSelect: () => void showItemInFolder(item.uid) },
          );
        }
        const marks = markEntries(chosen, video, mark);
        if (marks.length) entries.push(...(many ? [] : (["separator"] as const)), ...marks);
        entries.push("separator", { label: "Add tag…", icon: <Tag size={15} />, onSelect: () => askTagging({ kind: "add", uids }) });
        // Gone from disk: Archivist can forget it.
        if (!many && item.missing)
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
