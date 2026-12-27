// The sidebar's "Folders": the library's own folders on disk (design §4.2), whether or not
// Archivist organizes the files. A folder lists everything under it; its right-click menu tags
// everything in it, or each subfolder by its name.
import { ChevronDown, ChevronRight, Folder, FolderLock, FolderOpen, FolderTree, MoreHorizontal, Tags } from "lucide-react";
import { Fragment, useMemo, useState } from "react";
import { api, type FolderInfo, type LibrarySettings } from "../../api";
import { invalidateLibrary, useFolders, useSettings } from "../../api/queries";
import { isVideoLibrary, showPath } from "../../lib/format";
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
    const node: FolderNode = { ...f, name: showPath(f.path.slice(cut + 1)), children: [] };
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

/** The folder left as it is that `folder` is in (itself or one around it), if any. */
export function keptFolderOf(folder: string, kept: string[]): string | undefined {
  const f = folder.toLowerCase();
  return kept.find((k) => f === k.toLowerCase() || f.startsWith(`${k.toLowerCase()}/`));
}

/** Leave `folder` as it is, or organize it again (Settings › Folder structure). */
export async function setFolderKept(folder: string, keep: boolean) {
  try {
    const s: LibrarySettings = await api.settingsGet();
    const kept = s.keptFolders ?? [];
    const keptFolders = keep ? [...kept, folder] : kept.filter((k) => k.toLowerCase() !== folder.toLowerCase());
    await api.settingsSave({ ...s, keptFolders });
    invalidateLibrary();
    toast({
      tone: "success",
      title: keep ? `“${showPath(folder)}” is left as it is` : `“${showPath(folder)}” is organized again`,
      description: keep ? "Its items get no suggested place and never move." : "Archivist suggests places for its items again.",
    });
  } catch (e) {
    toast({ tone: "error", title: "Couldn’t change that", description: String(e) });
  }
}

/** What a folder offers: tag everything in it, tag its subfolders, leave it as it is, open it.
 * `organize`: the library's settings when it is organized (no "leave as it is" otherwise). */
export function folderEntries(folder: string, hasChildren: boolean, organize?: LibrarySettings): MenuEntry[] {
  const kept = organize?.organize ? keptFolderOf(folder, organize.keptFolders ?? []) : undefined;
  return [
    { label: "Tag everything in this folder…", icon: <Tags size={15} />, onSelect: () => askTagging({ kind: "folder", folder }) },
    { label: "Tag by subfolder…", icon: <FolderTree size={15} />, disabled: !hasChildren, onSelect: () => askTagging({ kind: "subfolders", folder }) },
    ...(organize?.organize
      ? kept === undefined
        ? [{ label: "Leave this folder as it is", icon: <FolderLock size={15} />, onSelect: () => void setFolderKept(folder, true) }]
        : kept.toLowerCase() === folder.toLowerCase()
          ? [{ label: "Organize this folder again", icon: <FolderLock size={15} />, onSelect: () => void setFolderKept(folder, false) }]
          : [{ label: `Left as it is (in ${showPath(kept)})`, icon: <FolderLock size={15} />, disabled: true, onSelect: () => {} }]
      : []),
    "separator",
    {
      label: "Open folder",
      icon: <FolderOpen size={15} />,
      onSelect: () => void api.openFolder(folder).catch((e) => toast({ tone: "error", title: "Couldn’t open the folder", description: String(e) })),
    },
  ];
}


export function LibraryFolders() {
  const view = useUI((s) => s.view);
  const go = useUI((s) => s.go);
  const library = useUI((s) => s.library);
  const video = isVideoLibrary(library?.kind);
  // Open at first only where folders are the way around: not beside the tree of an organized
  // library, nor where a folder holds one movie.
  const openKey = `foldersOpen.${library?.root ?? ""}`;
  const [shown, setShown] = useState<boolean>(() => load(openKey, !library?.organize && !video));
  const all = useFolders();
  // A movie's own folder only repeats the movie; an additional folder of the library ("Movies 2:") is always listed.
  const folders = useMemo(() => ({ data: library?.kind === "movies" ? (all.data ?? []).filter((f) => f.items > 1 || f.path.endsWith(":")) : all.data }), [all.data, library?.kind]);
  const settings = useSettings();
  const [open, setOpen] = useState<Set<string>>(new Set());
  const roots = useMemo(() => folderTree(folders.data ?? []), [folders.data]);
  const hasKids = useMemo(() => new Set((folders.data ?? []).map((f) => f.path.slice(0, Math.max(0, f.path.lastIndexOf("/")))).filter(Boolean)), [folders.data]);

  if (!folders.data?.length) return null;

  const toggleShown = () => {
    setShown(!shown);
    save(openKey, !shown);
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
          icon={<Folder size={15} />}
          count={n.items}
          depth={depth}
          dataKey={n.path}
          title={showPath(n.path)}
          alignLeaf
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
        return path ? folderEntries(path, hasKids.has(path), settings.data) : null;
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
