// Downloading online-only files and freeing up space: the confirmation (with the free-space and
// "being read" questions), the progress banner, and the buttons that start a request.
import { useQuery } from "@tanstack/react-query";
import { CheckCheck, Cloud, CloudDownload, HardDriveDownload, Tag, TriangleAlert, X } from "lucide-react";
import { useEffect, useState } from "react";
import { api, type CloudAction, type CloudPlan, type CloudScope } from "../../api";
import { libKey } from "../../api/queries";
import { confirmText, downloadAllLabel, downloadSomeLabel, freeUpSomeLabel, inUseText, progressText } from "../../lib/cloud";
import { isVideoLibrary, plural, readingWords } from "../../lib/format";
import { loadedItems, markReading } from "../../state/reader";
import { askCloud, useCloud } from "../../state/cloud";
import { askTagging } from "../../state/tagging";
import { useUI } from "../../state/store";
import { Button, Dialog, DropdownMenu, IconButton, Loading, ProgressBar, toast } from "../../ui";
import { AskLookupsButton } from "./AskLookups";
import { areVideos, markEntries } from "./ReadMark";

/** What a request would do (for a button's size, or its confirmation). */
export function useCloudPlan(action: CloudAction, scope: CloudScope | null, enabled = true) {
  const root = useUI((s) => s.library?.root ?? "");
  // Ask again whenever a request finishes or a scan changes what is online-only.
  const busy = useCloud((s) => !!s.progress);
  const scan = useUI((s) => s.scan?.phase ?? "idle");
  const key = scope?.kind === "items" ? [...scope.uids].sort().join(",") : "online-only";
  return useQuery({
    queryKey: [...libKey(root), "cloudPlan", action, key, busy, scan === "done" ? "idle" : scan],
    queryFn: () => api.cloudPlan(action, scope!),
    enabled: enabled && !!scope && !busy && !(scope.kind === "items" && !scope.uids.length),
    staleTime: 10_000,
  });
}

/** The online-only notice's "Download all 42 files (3.8 GB)". */
export function DownloadAllButton() {
  const plan = useCloudPlan("download", { kind: "online-only" });
  const running = useCloud((s) => !!s.progress);
  if (!plan.data?.files || running) return null;
  return (
    <div className="notice__actions">
      <Button size="sm" variant="secondary" icon={<CloudDownload size={14} />} onClick={() => askCloud("download", { kind: "online-only" })}>
        {downloadAllLabel(plan.data.files, plan.data.bytes)}
      </Button>
    </div>
  );
}

/** What can be done with several items: mark them, tag them, download them or free their space. */
export function SelectionActions({ uids, stretch }: { uids: string[]; stretch?: boolean }) {
  const kind = useUI((s) => s.library?.kind);
  const scope: CloudScope = { kind: "items", uids };
  const download = useCloudPlan("download", scope);
  const freeUp = useCloudPlan("free-up", scope);
  const running = useCloud((s) => !!s.progress);
  const items = loadedItems(uids);
  const video = areVideos(items, isVideoLibrary(kind));
  const marks = markEntries(items, video, (r) => void markReading({ uids }, r, plural(uids.length, "item"), readingWords(video)[r]));
  return (
    <>
      {marks.length > 0 && (
        <DropdownMenu
          align="start"
          trigger={
            <Button size="sm" variant="secondary" icon={<CheckCheck size={14} />}>
              Mark as…
            </Button>
          }
          items={marks}
        />
      )}
      <Button size="sm" variant="secondary" icon={<Tag size={14} />} onClick={() => askTagging({ kind: "add", uids })}>
        Add tag…
      </Button>
      <Button size="sm" variant={stretch ? "secondary" : "ghost"} icon={<X size={14} />} onClick={() => askTagging({ kind: "remove", uids })}>
        Remove tag…
      </Button>
      <AskLookupsButton scope={{ kind: "items", uids }} count={uids.length} size="sm" />
      {!running && !!download.data?.files && (
        <Button size="sm" variant="secondary" icon={<CloudDownload size={14} />} onClick={() => askCloud("download", scope)}>
          {downloadSomeLabel(download.data.files, download.data.bytes)}
        </Button>
      )}
      {!running && !!freeUp.data?.files && (
        <Button size="sm" variant={stretch ? "secondary" : "ghost"} icon={<Cloud size={14} />} onClick={() => askCloud("free-up", scope)}>
          {freeUpSomeLabel(freeUp.data.bytes)}
        </Button>
      )}
    </>
  );
}

/** Several items selected: "12 selected · Mark as… · Add tag… · Remove tag… · Download 12 files (860 MB) · Free up 2.1 GB". */
export function SelectionBar() {
  const selection = useUI((s) => s.selection);
  const select = useUI((s) => s.select);
  if (selection.length < 2) return null;
  return (
    <div className="selection-bar" role="region" aria-label="Selected items">
      <span className="selection-bar__count">{plural(selection.length, "item")} selected</span>
      <SelectionActions uids={selection} />
      <span className="selection-bar__spacer" />
      <IconButton size="sm" label="Clear the selection" icon={<X size={14} />} onClick={() => select(null)} />
    </div>
  );
}

/** "Downloading 12 of 42 files · 1.1 of 3.8 GB" with Stop. */
export function CloudBanner() {
  const p = useCloud((s) => s.progress);
  const [stopping, setStopping] = useState(false);
  useEffect(() => {
    if (!p) setStopping(false);
  }, [p]);
  if (!p) return null;
  return (
    <div className="scan-banner-wrap">
      <div className="scan-banner cloud-banner" role="status" aria-live="polite">
        {p.action === "download" ? <CloudDownload size={15} aria-hidden className="cloud-banner__icon" /> : <HardDriveDownload size={15} aria-hidden className="cloud-banner__icon" />}
        <span className="scan-banner__label">{progressText(p)}</span>
        <div className="scan-banner__bar">
          <ProgressBar value={p.bytesTotal ? p.bytesDone : p.filesDone} max={p.bytesTotal || p.filesTotal || 1} size="sm" label={p.action === "download" ? "Download progress" : "Freeing up space"} />
        </div>
        <Button
          size="sm"
          variant="ghost"
          disabled={stopping}
          onClick={() => {
            setStopping(true);
            api.cloudCancel().catch((e) => toast({ tone: "error", title: "Couldn't stop it", description: String(e) }));
          }}
        >
          {stopping ? "Stopping…" : "Stop"}
        </Button>
      </div>
    </div>
  );
}

/** The confirmation for the request in `useCloud().ask`. Mount once (LibraryScreen). */
export function CloudConfirm() {
  const ask = useCloud((s) => s.ask);
  const setAsk = useCloud((s) => s.setAsk);
  const [plan, setPlan] = useState<CloudPlan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [step, setStep] = useState<"confirm" | "in-use">("confirm");
  const [starting, setStarting] = useState(false);

  useEffect(() => {
    setPlan(null);
    setError(null);
    setStep("confirm");
    setStarting(false);
    if (!ask) return;
    let live = true;
    api
      .cloudPlan(ask.action, ask.scope)
      .then((p) => live && setPlan(p))
      .catch((e) => live && setError(String(e)));
    return () => {
      live = false;
    };
  }, [ask]);

  const close = () => setAsk(null);
  const start = () => {
    if (!ask) return;
    setStarting(true);
    api
      .cloudStart(ask.action, ask.scope)
      .then(close)
      .catch((e) => {
        setStarting(false);
        toast({ tone: "error", title: ask.action === "download" ? "Couldn't start the download" : "Couldn't free up space", description: String(e) });
        close();
      });
  };

  const empty = plan && plan.files === 0;
  const text = plan && !empty ? confirmText(plan, ask?.title) : null;
  const second = plan && step === "in-use" ? inUseText(plan) : null;
  const title = error
    ? "That didn’t work"
    : !plan
      ? ask?.action === "free-up"
        ? "Free up space"
        : "Download"
      : empty
        ? ask?.action === "download"
          ? "Nothing to download"
          : "Nothing to free up"
        : (second?.title ?? text!.title);

  const footer = (
    <>
      <Button variant="secondary" onClick={close}>
        {text ? "Cancel" : "Close"}
      </Button>
      {text && (
        <Button
          variant="primary"
          data-autofocus
          loading={starting}
          disabled={starting}
          onClick={() => (step === "confirm" && plan!.action === "free-up" && plan!.inUseCount > 0 ? setStep("in-use") : start())}
        >
          {second?.confirm ?? text.confirm}
        </Button>
      )}
    </>
  );

  return (
    <Dialog open={!!ask} onOpenChange={(o) => !o && close()} size="sm" title={title} footer={footer}>
      {error ? (
        <p className="cloud-confirm__text">{error}</p>
      ) : !plan ? (
        <Loading label="Adding up the sizes…" />
      ) : empty ? (
        <p className="cloud-confirm__text">
          {plan.action === "download"
            ? "These files are already on this computer."
            : plan.useFinder
              ? "Use “Remove Download” in Finder for files in Dropbox or OneDrive."
              : "Only files on this computer, inside a Dropbox, OneDrive or iCloud folder, can be made online-only."}
        </p>
      ) : second ? (
        <p className="cloud-confirm__text">{second.body}</p>
      ) : (
        <>
          <p className="cloud-confirm__text">{text!.body}</p>
          {text!.warning && (
            <p className="cloud-confirm__warning" role="note">
              <TriangleAlert size={14} aria-hidden />
              <span>{text!.warning}</span>
            </p>
          )}
          {text!.note && <p className="cloud-confirm__note">{text!.note}</p>}
        </>
      )}
    </Dialog>
  );
}
