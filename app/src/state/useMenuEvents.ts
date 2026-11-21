// Handles native menu items (Tauri `menu://<id>` events). A no-op with the mock backend.
import { useEffect } from "react";
import { api, type MenuId } from "../api";
import { invalidateLibrary } from "../api/queries";
import { toast } from "../ui";
import { useUI } from "./store";

async function handle(id: MenuId) {
  const s = useUI.getState();
  switch (id) {
    case "new-library":
      if (s.library) {
        await api.libraryClose().catch(() => undefined);
        s.closeLibrary();
      }
      useUI.getState().openSheet("create");
      break;
    case "open-library": {
      const dir = await api.pickFolder("Open a library folder");
      if (!dir) return;
      try {
        const lib = await api.libraryOpen(dir);
        await invalidateLibrary();
        useUI.getState().openLibrary(lib);
      } catch (e) {
        toast({ tone: "error", title: "Couldn't open that library", description: String(e) });
      }
      break;
    }
    case "close-library":
      if (!s.library) return;
      await api.libraryClose().catch(() => undefined);
      s.closeLibrary();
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
  }
}

/** Subscribe to native menu events. Mount once, at the root. */
export function useMenuEvents() {
  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    api
      .onMenu((id) => void handle(id))
      .then((u) => (cancelled ? u() : (off = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);
}
