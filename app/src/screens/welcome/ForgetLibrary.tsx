import { useState } from "react";
import { api, type IndexEntry, type RecentLibrary } from "../../api";
import { formatBytes } from "../../lib/format";
import { Button, Dialog, toast } from "../../ui";

/** A library being removed from the recent list that still has a search index on this computer. */
export interface Forgetting {
  library: RecentLibrary;
  index: IndexEntry;
}

/**
 * Removing a library from Recent: when this computer keeps a search index for it, offer to
 * delete that too (docs/indexing.md §4.6). Resolves to what to ask about, or null when the library
 * was removed right away (no index).
 */
export async function startForget(library: RecentLibrary, remove: (root: string) => Promise<unknown>): Promise<Forgetting | null> {
  const index = await api.indexForRoot(library.root).catch(() => null);
  if (index) return { library, index };
  await remove(library.root);
  return null;
}

export function ForgetLibraryDialog({
  forgetting,
  onClose,
  remove,
}: {
  forgetting: Forgetting | null;
  onClose: () => void;
  remove: (root: string) => Promise<unknown>;
}) {
  const [busy, setBusy] = useState(false);
  const finish = async (deleteIndex: boolean) => {
    if (!forgetting) return;
    setBusy(true);
    try {
      if (deleteIndex) {
        const bytes = await api.indexDeleteForRoot(forgetting.library.root);
        toast({ tone: "success", title: "Search index deleted", description: `${formatBytes(bytes)} freed.` });
      }
      await remove(forgetting.library.root);
      onClose();
    } catch (e) {
      toast({ tone: "error", title: "Couldn’t delete the search index", description: String(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open={!!forgetting}
      onOpenChange={(o) => !o && onClose()}
      size="sm"
      title={forgetting ? `Remove ${forgetting.library.name} from this list?` : "Remove from this list?"}
      footer={
        <>
          <Button variant="ghost" onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <div className="spacer" />
          <Button variant="secondary" onClick={() => finish(false)} disabled={busy}>
            Keep the text
          </Button>
          <Button variant="primary" onClick={() => finish(true)} loading={busy} data-autofocus>
            Delete it too
          </Button>
        </>
      }
    >
      {forgetting && (
        <p>
          Archivist keeps the text of this library’s books on this computer for searching ({formatBytes(forgetting.index.bytes)}). Delete it too? It is read
          again if you open the library later and turn search inside files on.
        </p>
      )}
    </Dialog>
  );
}
