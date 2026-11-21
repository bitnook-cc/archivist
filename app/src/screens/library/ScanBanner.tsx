import { useEffect } from "react";
import { api } from "../../api";
import { invalidateLibrary } from "../../api/queries";
import { plural } from "../../lib/format";
import { useUI } from "../../state/store";
import { Button, ProgressBar, Spinner, toast } from "../../ui";

const PHASE: Record<string, string> = {
  walking: "Looking for files…",
  hashing: "Scanning",
  analyzing: "Figuring out where things belong…",
};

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
          toast({
            tone: "success",
            title: "Scan finished",
            description: p.needsReview
              ? `${plural(p.newItems, "new item")} found. ${plural(p.needsReview, "item")} need${p.needsReview === 1 ? "s" : ""} a quick review.`
              : `${plural(p.newItems, "new item")} found.`,
            action: p.needsReview ? { label: "Review", onClick: () => go({ kind: "list", list: "review" }) } : undefined,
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
  const label =
    scan.phase === "hashing"
      ? `Scanning… ${scan.done.toLocaleString()} of ${scan.total.toLocaleString()} files`
      : PHASE[scan.phase] ?? "Working…";
  return (
    <div className="scan-banner" role="status" aria-live="polite">
      <Spinner size={14} />
      <span className="scan-banner__label">{label}</span>
      <div className="scan-banner__bar">
        <ProgressBar value={scan.phase === "walking" ? undefined : scan.done} max={scan.total || 1} size="sm" label="Scan progress" />
      </div>
      <Button size="sm" variant="ghost" onClick={() => api.scanCancel()}>
        Cancel
      </Button>
    </div>
  );
}
