// Which bulk-tagging dialog is open (screens/library/BulkTag.tsx, design §4.2).
import { create } from "zustand";

export type TaggingAsk =
  /** Add a tag to the selected items. */
  | { kind: "add"; uids: string[] }
  /** Remove tags from the selected items. */
  | { kind: "remove"; uids: string[] }
  /** Tag everything in a folder of the library ("" = all of it). */
  | { kind: "folder"; folder: string }
  /** Tag each folder directly in `folder` by its name, after a review. */
  | { kind: "subfolders"; folder: string };

export const useTagging = create<{ ask: TaggingAsk | null; setAsk: (a: TaggingAsk | null) => void }>((set) => ({
  ask: null,
  setAsk: (ask) => set({ ask }),
}));

export const askTagging = (a: TaggingAsk) => useTagging.getState().setAsk(a);

/** A folder's own name ("5e" for "D&D/5e"); "the library folder" for "". */
export const folderName = (folder: string) => folder.split("/").pop() || "the library folder";
