// Opening a library, wherever it starts (Welcome, recent list, File › Open): opened, or a
// problem the user can resolve in the OpenProblemDialog (D2 / D3).
import { api, type OpenOutcome } from "../api";
import { invalidateLibrary } from "../api/queries";
import { toast } from "../ui";
import { useUI } from "./store";

/** Act on an open outcome. Resolves to true when a library is now open. */
export async function handleOutcome(root: string, outcome: OpenOutcome, restoreId?: string): Promise<boolean> {
  const s = useUI.getState();
  if (outcome.kind === "opened") {
    const was = s.library?.root;
    // The library on screen changes first, which drops the previous one's cache: nothing of
    // it is fetched again from the library that just opened (F4).
    s.openLibrary(outcome.info);
    s.setOpenProblem(null);
    // The same library opened again (e.g. a restored backup): what was cached is out of date.
    if (was === outcome.info.root) await invalidateLibrary();
    return true;
  }
  if (outcome.kind === "closed") {
    // Only after a backup restore: the library was closed and couldn't be opened again (S16).
    s.closeLibrary();
    toast({ tone: "error", title: "The library couldn’t be opened again", description: outcome.message, duration: 0 });
    return false;
  }
  s.setOpenProblem({ root, outcome, restoreId });
  return false;
}

/**
 * While another library opens, the one on screen takes no input (S13): a click meant for it
 * must not reach the new one. Resolves with `work`'s result.
 */
export async function whileSwitching<T>(work: () => Promise<T>): Promise<T> {
  useUI.getState().setSwitching(true);
  try {
    return await work();
  } finally {
    useUI.getState().setSwitching(false);
  }
}

/** Open the library at `root`; errors become a toast (the library that was open stays open). */
export async function openLibraryAt(root: string, force = false): Promise<boolean> {
  try {
    return await whileSwitching(async () => handleOutcome(root, await api.libraryOpen(root, force)));
  } catch (e) {
    toast({ tone: "error", title: "Couldn't open that library", description: String(e) });
    return false;
  }
}
