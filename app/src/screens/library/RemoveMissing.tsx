import { useState } from "react";
import { create } from "zustand";
import { api } from "../../api";
import { invalidateLibrary } from "../../api/queries";
import { plural } from "../../lib/format";
import { useBusy, useUI } from "../../state/store";
import { Button, Dialog, toast } from "../../ui";

/** What "Remove from library" is about to remove: some items, or every item with a missing file. */
export interface RemoveTarget {
  /** Omitted: every item with a missing file (the Missing list's "Remove all"). */
  uids?: string[];
  /** How many items. */
  count: number;
  /** The one item's title, to name it. */
  title?: string;
}

export const useRemoveMissing = create<{ target: RemoveTarget | null }>(() => ({ target: null }));

/** Ask whether to remove missing items from the library. */
export const askRemoveMissing = (target: RemoveTarget) => useRemoveMissing.setState({ target });

/**
 * "Remove from library" for items whose files are gone: Archivist forgets the missing files and
 * deletes the items left without one (with their reading progress and tags). Nothing on disk
 * changes; a file that comes back is found again by the next scan, as a new item.
 */
export function RemoveMissingDialog() {
  const target = useRemoveMissing((s) => s.target);
  const busy = useBusy();
  const [removing, setRemoving] = useState(false);
  const close = () => {
    if (!removing) useRemoveMissing.setState({ target: null });
  };

  async function onRemove() {
    if (!target) return;
    setRemoving(true);
    try {
      const report = await api.itemsForgetMissing(target.uids);
      useRemoveMissing.setState({ target: null });
      const ui = useUI.getState();
      if (ui.selectedUid && (!target.uids || target.uids.includes(ui.selectedUid))) ui.select(null);
      await invalidateLibrary();
      toast({
        tone: "success",
        title: report.items ? `Removed ${plural(report.items, "item")} from the library` : `Forgot ${plural(report.files, "missing file")}`,
        description: "Nothing on disk was changed.",
      });
    } catch (e) {
      toast({ tone: "error", title: "Couldn’t remove that", description: String(e) });
    } finally {
      setRemoving(false);
    }
  }

  const one = target?.count === 1;
  const title = !target
    ? "Remove from the library?"
    : one && target.title
      ? `Remove “${target.title}” from the library?`
      : `Remove ${plural(target.count, "missing item")} from the library?`;
  return (
    <Dialog
      open={!!target}
      onOpenChange={(o) => !o && close()}
      size="sm"
      locked={removing}
      title={title}
      footer={
        <>
          <Button variant="ghost" onClick={close} disabled={removing} data-autofocus>
            Cancel
          </Button>
          <div className="spacer" />
          <Button variant="danger" onClick={onRemove} loading={removing} disabled={busy}>
            Remove
          </Button>
        </>
      }
    >
      <p>
        {one ? "Its files are" : "Their files are"} no longer in the library folder. Archivist forgets {one ? "it" : "them"}, with reading progress and tags. Nothing on
        disk is changed.
      </p>
      <p className="muted">If a file comes back, the next scan adds it again as a new item.</p>
      {busy && <p className="muted">Archivist is still working on this library. You can remove {one ? "it" : "them"} as soon as that’s done.</p>}
    </Dialog>
  );
}
