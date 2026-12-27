import { FolderPlus, FolderSearch, HardDrive, MoreHorizontal, Trash2, Unplug } from "lucide-react";
import { useState } from "react";
import { create } from "zustand";
import { api, type LibraryFolder } from "../../api";
import { invalidateLibrary, useLibraryFolders } from "../../api/queries";
import { plural } from "../../lib/format";
import { useBusy, useUI } from "../../state/store";
import { Button, Dialog, DropdownMenu, IconButton, toast } from "../../ui";

/** The folder "Take it out of the library?" is asking about. */
export const useRemoveFolder = create<{ folder: LibraryFolder | null }>(() => ({ folder: null }));

const BUSY_HINT = "As soon as Archivist is done with the library";

/** Pick where the additional folder `name` is now, and scan it. */
export async function locateFolder(name: string) {
  try {
    const path = await api.pickFolder(`Where is “${name}” now?`);
    if (!path) return;
    await api.libraryFolderLocate(name, path);
    await invalidateLibrary();
    toast({ tone: "success", title: `“${name}” is connected`, description: "Archivist is looking through it now." });
  } catch (e) {
    toast({ tone: "error", title: "Couldn’t use that folder", description: String(e) });
  }
}

/**
 * Settings › General: the library folder and the additional folders whose files belong to the
 * library too (another drive, say). Changes take effect right away, outside the settings draft.
 */
export function LibraryFoldersField() {
  const library = useUI((s) => s.library)!;
  const folders = useLibraryFolders();
  const busy = useBusy();
  const [adding, setAdding] = useState(false);

  async function add() {
    setAdding(true);
    try {
      const path = await api.pickFolder("Add a folder to this library");
      if (!path) return;
      const name = await api.libraryFolderAdd(path);
      await invalidateLibrary();
      toast({ tone: "success", title: `“${name}” is part of the library now`, description: "Archivist is looking through it." });
    } catch (e) {
      toast({ tone: "error", title: "Couldn’t add that folder", description: String(e) });
    } finally {
      setAdding(false);
    }
  }

  return (
    <div className="field">
      <span className="field__label">Folders</span>
      <ul role="list" className="lib-folders">
        <li className="lib-folder">
          <HardDrive size={16} className="lib-folder__icon" aria-hidden />
          <div className="lib-folder__text">
            <strong>Library folder</strong>
            <span className="lib-folder__path" data-selectable>{library.root}</span>
          </div>
        </li>
        {(folders.data ?? []).map((f) => (
          <li key={f.name} className="lib-folder">
            {f.available ? <HardDrive size={16} className="lib-folder__icon" aria-hidden /> : <Unplug size={16} className="lib-folder__icon" aria-hidden />}
            <div className="lib-folder__text">
              <strong>{f.name}</strong>
              <span className="lib-folder__path" data-selectable>{f.path ?? f.hint}</span>
              <span className="muted">
                {plural(f.items, "item")}
                {!f.available && (f.path ? " · not connected" : " · not set up on this computer")}
              </span>
            </div>
            {!f.available && (
              <Button size="sm" variant="secondary" disabled={busy} title={busy ? BUSY_HINT : undefined} onClick={() => void locateFolder(f.name)}>
                Locate…
              </Button>
            )}
            <DropdownMenu
              align="end"
              trigger={<IconButton size="sm" label={`More for ${f.name}`} icon={<MoreHorizontal size={15} />} />}
              items={[
                { label: "Choose another place…", icon: <FolderSearch size={15} />, disabled: busy, onSelect: () => void locateFolder(f.name) },
                { label: "Take out of the library…", icon: <Trash2 size={15} />, danger: true, disabled: busy, onSelect: () => useRemoveFolder.setState({ folder: f }) },
              ]}
            />
          </li>
        ))}
      </ul>
      <div>
        <Button size="sm" variant="secondary" icon={<FolderPlus size={15} />} onClick={() => void add()} loading={adding} disabled={busy} title={busy ? BUSY_HINT : undefined}>
          Add folder…
        </Button>
      </div>
      <p className="field__hint">
        Add folders from other places, such as a second drive: their files show up in this library too. Archivist’s own records stay in the library folder, and
        organizing keeps every file in the folder it is in.
      </p>
    </div>
  );
}

/** Taking a folder out: Archivist forgets its items, the files stay. */
export function RemoveFolderDialog() {
  const folder = useRemoveFolder((s) => s.folder);
  const busy = useBusy();
  const [removing, setRemoving] = useState(false);
  const close = () => {
    if (!removing) useRemoveFolder.setState({ folder: null });
  };

  async function onRemove() {
    if (!folder) return;
    setRemoving(true);
    try {
      const report = await api.libraryFolderRemove(folder.name);
      useRemoveFolder.setState({ folder: null });
      const ui = useUI.getState();
      ui.select(null);
      // Its page has nothing left to show.
      if (ui.view.kind === "folder" && ui.view.path.split("/")[0] === `${folder.name}:`) ui.go({ kind: "list", list: "all" });
      await invalidateLibrary();
      toast({ tone: "success", title: `Took “${folder.name}” out of the library`, description: `${plural(report.items, "item")} removed. The files are untouched.` });
    } catch (e) {
      toast({ tone: "error", title: "Couldn’t take the folder out", description: String(e) });
    } finally {
      setRemoving(false);
    }
  }

  return (
    <Dialog
      open={!!folder}
      onOpenChange={(o) => !o && close()}
      size="sm"
      locked={removing}
      title={folder ? `Take “${folder.name}” out of the library?` : "Take the folder out?"}
      footer={
        <>
          <Button variant="ghost" onClick={close} disabled={removing} data-autofocus>
            Cancel
          </Button>
          <div className="spacer" />
          <Button variant="danger" onClick={onRemove} loading={removing} disabled={busy}>
            Take Out
          </Button>
        </>
      }
    >
      <p>
        {folder?.items
          ? `Archivist forgets the ${folder.items === 1 ? "item" : `${folder.items.toLocaleString()} items`} in it, with their tags, places and progress. Items that also have a file in another folder stay.`
          : "It holds no items."}{" "}
        The files stay exactly where they are.
      </p>
      {folder && !folder.available && folder.items > 0 && <p className="muted">If its drive is only unplugged, there’s nothing to do: Archivist keeps everything until it’s back.</p>}
    </Dialog>
  );
}
