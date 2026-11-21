// Opening a library, wherever it starts (Welcome, recent list, File › Open): opened, or a
// problem the user can resolve in the OpenProblemDialog (D2 / D3).
import { api, type OpenOutcome } from "../api";
import { invalidateLibrary } from "../api/queries";
import { toast } from "../ui";
import { useUI } from "./store";

/** Act on an open outcome. Resolves to true when a library is now open. */
export async function handleOutcome(root: string, outcome: OpenOutcome): Promise<boolean> {
  if (outcome.kind === "opened") {
    await invalidateLibrary();
    useUI.getState().openLibrary(outcome.info);
    useUI.getState().setOpenProblem(null);
    return true;
  }
  useUI.getState().setOpenProblem({ root, outcome });
  return false;
}

/** Open the library at `root`; errors become a toast (the library that was open stays open). */
export async function openLibraryAt(root: string, force = false): Promise<boolean> {
  try {
    return await handleOutcome(root, await api.libraryOpen(root, force));
  } catch (e) {
    toast({ tone: "error", title: "Couldn't open that library", description: String(e) });
    return false;
  }
}
