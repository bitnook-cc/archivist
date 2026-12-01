// The sidebar's "Folders": the library's own folders on disk (design §4.2), whether or not
// Archivist organizes the files. A folder lists everything under it; its right-click menu tags
// everything in it, or each subfolder by its name.
import { ChevronDown, ChevronRight, Folder, FolderOpen, FolderTree, MoreHorizontal, Tags } from "lucide-react";
import { Fragment, useMemo, useState } from "react";
import { api, type FolderInfo } from "../../api";
import { useFolders } from "../../api/queries";
import { load, save, useUI } from "../../state/store";
import { askTagging } from "../../state/tagging";
import { ContextMenu, DropdownMenu, IconButton, SidebarItem, SidebarSection, toast, type MenuEntry } from "../../ui";

interface FolderNode extends FolderInfo {
  name: string;
  children: FolderNode[];
}

/** Folder paths ("a", "a/b") → a tree, by name. */
export function folderTree(folders: FolderInfo[]): FolderNode[] {
  const byPath = new Map<string, FolderNode>();
  const roots: FolderNode[] = [];
  for (const f of [...folders].sort((a, b) => a.path.length - b.path.length)) {
    const cut = f.path.lastIndexOf("/");
    const node: FolderNode = { ...f, name: f.path.slice(cut + 1), children: [] };
    byPath.set(f.path, node);
    const parent = cut > 0 ? byPath.get(f.path.slice(0, cut)) : undefined;
    (parent ? parent.children : roots).push(node);
  }
  const sort = (list: FolderNode[]) => {
    list.sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }));
    list.forEach((n) => sort(n.children));
  };
  sort(roots);
  return roots;
}

/** What a folder offers: tag everything in it, tag its subfolders, open it. */
export function folderEntries(folder: string, hasChildren: boolean): MenuEntry[] {
  return [
    { label: "Tag everything in this folder…", icon: <Tags size={15} />, onSelect: () => askTagging({ kind: "folder", folder }) },
    { label: "Tag by subfolder…", icon: <FolderTree size={15} />, disabled: !hasChildren, onSelect: () => askTagging({ kind: "subfolders", folder }) },
    "separator",
    {
      label: "Open folder",
      icon: <FolderOpen size={15} />,
      onSelect: () => void api.openFolder(folder).catch((e) => toast({ tone: "error", title: "Couldn’t open the folder", description: String(e) })),
    },
  ];
}

const OPEN_KEY = "foldersOpen";

export function LibraryFolders() {
  const view = useUI((s) => s.view);
  const go = useUI((s) => s.go);
  const [shown, setShown] = useState<boolean>(() => load(OPEN_KEY, true));
  const folders = useFolders();
  const [open, setOpen] = useState<Set<string>>(new Set());
  const roots = useMemo(() => folderTree(folders.data ?? []), [folders.data]);
  const hasKids = useMemo(() => new Set((folders.data ?? []).map((f) => f.path.slice(0, Math.max(0, f.path.lastIndexOf("/")))).filter(Boolean)), [folders.data]);

  if (!folders.data?.length) return null;

  const toggleShown = () => {
    setShown(!shown);
    save(OPEN_KEY, !shown);
  };
  const toggle = (path: string) =>
    setOpen((s) => {
      const next = new Set(s);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });

  const render = (n: FolderNode, depth: number): JSX.Element => {
    const kids = n.children.length > 0;
    const isOpen = open.has(n.path);
    return (
      <Fragment key={n.path}>
        <SidebarItem
          label={n.name}
          icon={depth === 0 ? <Folder size={15} /> : undefined}
          count={n.items}
          depth={depth}
          dataKey={n.path}
          title={n.path}
          active={view.kind === "folder" && view.path === n.path}
          onClick={() => go({ kind: "folder", path: n.path })}
          expanded={kids ? isOpen : undefined}
          onToggle={() => toggle(n.path)}
        />
        {kids && isOpen && n.children.map((c) => render(c, depth + 1))}
      </Fragment>
    );
  };

  return (
    <ContextMenu
      entriesFor={(el) => {
        const path = el.closest<HTMLElement>("[data-key]")?.dataset.key;
        return path ? folderEntries(path, hasKids.has(path)) : null;
      }}
    >
      <div className="sidebar-folders">
        <SidebarSection
          title="Folders"
          action={
            <span className="sidebar__heading-actions">
              <DropdownMenu
                align="end"
                trigger={<IconButton size="sm" label="Tag folders" icon={<MoreHorizontal size={14} />} />}
                items={[{ label: "Tag by subfolder…", icon: <FolderTree size={15} />, onSelect: () => askTagging({ kind: "subfolders", folder: "" }) }]}
              />
              <IconButton size="sm" label={shown ? "Hide folders" : "Show folders"} icon={shown ? <ChevronDown size={14} /> : <ChevronRight size={14} />} onClick={toggleShown} />
            </span>
          }
        >
          {shown && roots.map((n) => render(n, 0))}
        </SidebarSection>
      </div>
    </ContextMenu>
  );
}
