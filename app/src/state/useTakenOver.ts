// Another computer opened the library while it was open here (a synced library): the shell closed
// it here to keep it safe. Say so calmly, and leave the library.
import { useEffect } from "react";
import { api, type TakenOver } from "../api";
import { toast } from "../ui";
import { useUI } from "./store";

export function handleTakenOver(e: TakenOver) {
  const s = useUI.getState();
  if (s.library?.session !== e.session) return;
  s.closeLibrary();
  toast({
    title: `This library was opened on ${e.host}`,
    description: "It was closed here to keep it safe. Nothing was lost. You can open it again here once it is closed there.",
    duration: 0,
  });
}

/** Mount once, at the root. */
export function useTakenOver() {
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    api
      .onTakenOver(handleTakenOver)
      .then((u) => (cancelled ? u() : (unlisten = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
}
