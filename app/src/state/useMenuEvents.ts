// Handles native menu items (Tauri `menu://<id>` events). A no-op with the mock backend.
import { useEffect } from "react";
import { api, type MenuId } from "../api";
import { openLibraryAt } from "./openFlow";
import { toast } from "../ui";
import { ORGANIZING_HINT, useUI } from "./store";
import { askDeleteLibrary } from "../screens/settings/DeleteLibrary";
import { useReader } from "./reader";
import { goBack, goForward } from "./navigation";

/** Close the open library; false (with a toast) if that isn't possible right now. */
async function closeOpen(): Promise<boolean> {
  try {
    await api.libraryClose();
  } catch (e) {
    toast({ title: "Not right now", description: String(e) });
    return false;
  }
  useUI.getState().closeLibrary();
  return true;
}

export async function handleMenu(id: MenuId) {
  const s = useUI.getState();
  // While files are being moved, nothing may switch or close the library (F5).
  if (s.sheetLocked && ["new-library", "open-library", "close-library", "delete-library", "rescan", "settings"].includes(id)) {
    toast({ title: ORGANIZING_HINT });
    return;
  }
  switch (id) {
    case "new-library":
      // The open library stays until the new one is created: cancelling loses nothing.
      s.openSheet("create");
      break;
    case "open-library": {
      const dir = await api.pickFolder("Open a library folder");
      if (!dir) return;
      // A failed open leaves the library that was open as it was (the core opens the new one first).
      await openLibraryAt(dir);
      break;
    }
    case "close-library":
      // Ctrl+W with a document shown closes its tab, not the library.
      if (useReader.getState().active) {
        useReader.getState().close();
        return;
      }
      if (!s.library) return;
      await closeOpen();
      break;
    case "delete-library":
      if (s.library) askDeleteLibrary();
      break;
    case "rescan":
      if (!s.library) return;
      api.scanStart().catch((e) => toast({ tone: "error", title: "Couldn't start a scan", description: String(e) }));
      break;
    case "settings":
      if (s.library) s.openSheet("settings");
      break;
    case "find":
      // Reuse the library screen's Ctrl/Cmd+F handling.
      if (s.library) window.dispatchEvent(new KeyboardEvent("keydown", { key: "f", ctrlKey: true, metaKey: true }));
      break;
    case "toggle-inspector":
      if (s.library) s.toggleInspector();
      break;
    case "back":
      goBack();
      break;
    case "forward":
      goForward();
      break;
  }
}

/** Subscribe to native menu events. Mount once, at the root. */
export function useMenuEvents() {
  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    api
      .onMenu((id) => void handleMenu(id))
      .then((u) => (cancelled ? u() : (off = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);
}
