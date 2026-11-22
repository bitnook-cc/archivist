import { useState } from "react";
import { create } from "zustand";
import { api } from "../../api";
import { keys, queryClient } from "../../api/queries";
import { useBusy, useUI } from "../../state/store";
import { Button, Dialog, toast } from "../../ui";

/** Whether the "Delete the library?" confirmation is showing (File › Delete Library…, Settings › General). */
export const useDeleteLibrary = create<{ asking: boolean }>(() => ({ asking: false }));

/** Ask whether to delete the open library. */
export const askDeleteLibrary = () => useDeleteLibrary.setState({ asking: true });

/**
 * Deleting the open library (design §3): Archivist forgets it, the files stay. The shell stops the
 * library like closing it does, then deletes `.archivist` and the search index; the Welcome screen
 * follows. Refused (with the reason) while a scan, Organize or look-up runs, while an Organize run
 * was interrupted, or while another computer has the library open.
 */
export function DeleteLibraryDialog() {
  const asking = useDeleteLibrary((s) => s.asking);
  const library = useUI((s) => s.library);
  const busy = useBusy();
  const organizing = useUI((s) => s.sheetLocked);
  const [deleting, setDeleting] = useState(false);
  const open = asking && !!library;
  const close = () => {
    if (!deleting) useDeleteLibrary.setState({ asking: false });
  };

  async function onDelete() {
    setDeleting(true);
    try {
      const result = await api.libraryDelete();
      useDeleteLibrary.setState({ asking: false });
      useUI.getState().closeLibrary();
      void queryClient.invalidateQueries({ queryKey: keys.recent });
      if (result.error) {
        toast({ tone: "error", title: "Couldn’t delete the library", description: result.error });
      } else {
        toast({
          tone: "success",
          title: `Deleted the library “${result.name}”.`,
          description: result.leftover
            ? `Your files are untouched. A few of Archivist’s own files are still in use and stay in ${result.leftover}. You can delete that folder later.`
            : "Your files are untouched.",
        });
      }
    } catch (e) {
      // Refused before anything happened: the library is still open.
      toast({ tone: "error", title: "Couldn’t delete the library", description: String(e) });
    } finally {
      setDeleting(false);
    }
  }

  const waiting = busy || organizing;
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !o && close()}
      size="sm"
      locked={deleting}
      title={library ? `Delete the library “${library.name}”?` : "Delete the library?"}
      footer={
        <>
          <Button variant="ghost" onClick={close} disabled={deleting} data-autofocus>
            Cancel
          </Button>
          <div className="spacer" />
          <Button variant="danger" onClick={onDelete} loading={deleting} disabled={waiting}>
            Delete Library
          </Button>
        </>
      }
    >
      <p>
        Archivist forgets this library: its catalog, tags and places, reading progress, Organize history, backups, covers and search index. Your files and
        folders stay exactly where they are.
      </p>
      {waiting && <p className="muted">Archivist is still working on this library. You can delete it as soon as that’s done.</p>}
    </Dialog>
  );
}
