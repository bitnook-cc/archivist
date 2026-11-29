import { useEffect } from "react";
import { api } from "../api";
import { invalidateLibrary } from "../api/queries";
import { plural } from "../lib/format";
import { toast } from "../ui";
import { useUI } from "./store";

/**
 * The assistant's answers (an MCP client such as Claude; design §7.5) are applied by the app every
 * few seconds: the lists, tags and Details follow. Answers that could not be applied are said once.
 * Mount once, at the root.
 */
export function useAssistantEvents() {
  const root = useUI((s) => s.library?.root);
  useEffect(() => {
    if (!root) return;
    let stop: (() => void) | undefined;
    let cancelled = false;
    void api
      .onAssistantImported((e) => {
        if (e.session !== useUI.getState().library?.session) return;
        void invalidateLibrary();
        if (e.failed.length)
          toast({
            tone: "error",
            title: `${plural(e.failed.length, "answer")} from the assistant couldn’t be applied`,
            description: e.failed[0],
          });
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
