import { useEffect } from "react";
import { api } from "../../api";
import { invalidateLibrary } from "../../api/queries";
import type { ScanProgress } from "../../api";
import { plural } from "../../lib/format";
import { useUI } from "../../state/store";
import { Button, ProgressBar, Spinner, toast } from "../../ui";

const of = (p: ScanProgress) => (p.total ? ` ${p.done.toLocaleString()} of ${p.total.toLocaleString()}` : "");

/** What the scan is doing, in plain words. */
export function scanLabel(p: ScanProgress) {
  switch (p.phase) {
    case "walking":
      return "Looking for files…";
    case "hashing":
      return `Reading files…${of(p)}`;
    case "analyzing":
      switch (p.step) {
        case "finishing":
          return "Wrapping up the scan…";
        case "extracting":
          return `Reading titles and series info…${of(p)}`;
        case "grouping":
          return "Grouping files that belong together…";
        case "writing":
          return "Saving suggestions…";
        default:
          return `Figuring out where things belong…${of(p)}`;
      }
    default:
      return "Working…";
  }
}

/** Subscribes to scan progress events for the open library. Mount once. */
export function useScanEvents() {
  const setScan = useUI((s) => s.setScan);
  const go = useUI((s) => s.go);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    let lastRefresh = 0;
    api
      .onScanProgress((p) => {
        if (p.phase === "done") {
          setScan(null);
          invalidateLibrary();
          const { firstRun, setFirstRun, view } = useUI.getState();
          if (firstRun) {
            // First scan of a new library: lead straight to review.
            setFirstRun(false);
            if (p.needsReview) {
              if (!(view.kind === "list" && view.list === "review")) go({ kind: "list", list: "review" });
              return;
            }
          }
          // Rescans that found nothing new stay quiet.
          if (!p.newItems) return;
          const onReview = view.kind === "list" && view.list === "review";
          toast({
            tone: "success",
            title: `Found ${plural(p.newItems, "new item")}`,
            description: p.needsReview && !onReview ? `${plural(p.needsReview, "item")} ${p.needsReview === 1 ? "is" : "are"} waiting for a quick look.` : undefined,
            action: p.needsReview && !onReview ? { label: "Review", onClick: () => go({ kind: "list", list: "review" }) } : undefined,
          });
        } else if (p.phase === "cancelled") {
          setScan(null);
          invalidateLibrary();
          toast({ title: "Scan stopped", description: "Anything already found has been kept." });
        } else if (p.phase === "error") {
          setScan(null);
          toast({ tone: "error", title: "Scan failed", description: p.error });
        } else {
          setScan(p);
          // Items appear as they are found: refresh lists now and then.
          if (Date.now() - lastRefresh > 3000) {
            lastRefresh = Date.now();
            invalidateLibrary();
          }
        }
      })
      .then((u) => (cancelled ? u() : (unlisten = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [setScan, go]);
}

export function ScanBanner() {
  const scan = useUI((s) => s.scan);
  if (!scan) return null;
  const label = scanLabel(scan);
  const indeterminate = scan.phase === "walking" || !scan.total;
  return (
    <div className="scan-banner" role="status" aria-live="polite">
      <Spinner size={14} />
      <span className="scan-banner__label">{label}</span>
      <div className="scan-banner__bar">
        <ProgressBar value={indeterminate ? undefined : scan.done} max={scan.total || 1} size="sm" label="Scan progress" />
      </div>
      <Button size="sm" variant="ghost" onClick={() => api.scanCancel()}>
        Cancel
      </Button>
    </div>
  );
}
