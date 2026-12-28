import { useEffect } from "react";
import { api } from "../api";
import { invalidateLibrary } from "../api/queries";
import { useUI } from "./store";

/** Suggestions follow a placement a few seconds later: the lists and counts with them. Mount once, at the root. */
export function useSuggested() {
  const root = useUI((s) => s.library?.root);
  useEffect(() => {
    if (!root) return;
    let stop: (() => void) | undefined;
    let cancelled = false;
    void api
      .onSuggested((e) => {
        if (e.session === useUI.getState().library?.session) void invalidateLibrary();
      })
      .then((un) => {
        if (cancelled) un();
        else stop = un;
      });
    return () => {
      cancelled = true;
      stop?.();
    };
  }, [root]);
}
