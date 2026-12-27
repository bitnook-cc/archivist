// Scan progress for the open library: one listener for the whole app (S6), mounted at the root
// so no event is missed while screens change, and synced with `scan_status` whenever a library
// opens (or the page reloads).
import { useEffect } from "react";
import { api, isInterrupted, reportIfInterrupted, type ScanProgress } from "../api";
import { invalidateLibrary } from "../api/queries";
import { isCurrent } from "../api/session";
import { plural } from "../lib/format";
import { toast } from "../ui";
import { checkIndexPrompt } from "./indexing";
import { noticeFor, useUI } from "./store";

const TERMINAL = ["done", "cancelled", "error"];

/** Counts terminal events, so a slow `scan_status` answer can't undo a newer "done". */
let terminalSeen = 0;
/** Sessions whose scan end was handled (`scan_status` keeps answering with it, S18). */
const handledTerminal = new Set<number>();

export function handleScanEvent(p: ScanProgress, lastRefresh: { at: number }) {
  const s = useUI.getState();
  // Not for a library that was closed or replaced (S13, F4).
  if (!s.library || !isCurrent(p)) return;
  if (!TERMINAL.includes(p.phase)) {
    s.setScan(p);
    // Items appear as they are found: refresh lists now and then.
    if (Date.now() - lastRefresh.at > 3000) {
      lastRefresh.at = Date.now();
      void invalidateLibrary();
    }
    return;
  }
  terminalSeen++;
  if (p.session != null) handledTerminal.add(p.session);
  s.setScan(null);
  void invalidateLibrary();
  const wasFirstRun = s.firstRun;
  // The first scan is over however it ended; a later rescan must not jump to review.
  if (wasFirstRun) s.setFirstRun(false);
  if (p.phase === "cancelled") {
    const found = p.newItems ?? 0;
    toast({
      title: "Scan stopped",
      description: found
        ? `${plural(found, "item")} found so far ${found === 1 ? "is" : "are"} kept. Scan again to pick up the rest.`
        : "Anything already found has been kept.",
    });
    return;
  }
  if (p.phase === "error") {
    // An interrupted organize: offer to finish it or put it back instead of an error.
    if (isInterrupted(p.error)) return reportIfInterrupted(p.error);
    toast({ tone: "error", title: "The scan didn't finish", description: p.error, duration: 0 });
    return;
  }
  s.setScanNotice(noticeFor(p, s.library.root));
  // Search inside files: the one-time prompt, for libraries with a lot of text.
  void checkIndexPrompt();
  const skipped = { excluded: p.excluded ?? 0, skippedEmpty: p.skippedEmpty ?? 0 };
  s.setLastSkipped(skipped);
  const { view, go } = useUI.getState();
  const onReview = view.kind === "list" && view.list === "review";
  // Where files stay where they are, reviewing is there when wanted: nothing leads to it.
  const toReview = useUI.getState().library?.organize ? p.needsReview : 0;
  if (wasFirstRun && toReview) {
    // First scan of a new library: lead straight to review.
    if (!onReview) go({ kind: "list", list: "review" });
    return;
  }
  // Rescans that found nothing new stay quiet, unless new skip rules just took effect.
  if (!p.newItems) {
    if (skipped.excluded) toast({ title: `${plural(skipped.excluded, "file")} ${skipped.excluded === 1 ? "is" : "are"} now skipped by your rules` });
    return;
  }
  toast({
    tone: "success",
    title: `Found ${plural(p.newItems, "new item")}`,
    description:
      [toReview && !onReview ? `${plural(toReview, "item")} ${toReview === 1 ? "is" : "are"} waiting for a quick look.` : null, skipped.excluded ? `${plural(skipped.excluded, "file")} skipped by your rules.` : null]
        .filter(Boolean)
        .join(" ") || undefined,
    action: toReview && !onReview ? { label: "Review", onClick: () => go({ kind: "list", list: "review" }) } : undefined,
  });
}

/** Mount once, at the root. */
export function useScanEvents() {
  const root = useUI((s) => s.library?.root);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const lastRefresh = { at: 0 };
    api
      .onScanProgress((p) => handleScanEvent(p, lastRefresh))
      .then((u) => (cancelled ? u() : (unlisten = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  // Catch up with a scan that started before we listened (or before a reload).
  useEffect(() => {
    if (!root) return;
    const seen = terminalSeen;
    api
      .scanStatus()
      .then((p) => {
        const s = useUI.getState();
        if (s.library?.root !== root || terminalSeen !== seen || !p) return;
        if (!TERMINAL.includes(p.phase)) s.setScan(p);
        // A scan that ended before we listened (a fast first scan, S18): its result once.
        else if (p.session != null && p.session === s.library.session && !handledTerminal.has(p.session)) handleScanEvent(p, { at: 0 });
      })
      .catch(() => undefined);
  }, [root]);
}
