import { Cloud, CloudOff, Copy, FileWarning, FolderSearch, Info, MonitorSmartphone, Network, Unplug, X } from "lucide-react";
import { useEffect, useState } from "react";
import { locateFolder } from "../settings/AdditionalFolders";
import { api, type LibraryWarning, type ScanProgress } from "../../api";
import { plural, relativeTime, showPath } from "../../lib/format";
import { changedText, detailsUnreadableText, dismissOnlineOnly, onlineOnlyText, useUI } from "../../state/store";
import { Button, IconButton, ProgressBar, Spinner, toast } from "../../ui";
import { LookupBanner } from "./LookupBanner";
import { CloudBanner, DownloadAllButton } from "./CloudActions";
import { IndexBanner } from "./IndexBanner";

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

const startScan = (confirm = false) =>
  (confirm ? api.scanConfirmMissing() : api.scanStart()).catch((e) => toast({ tone: "error", title: "Couldn't start a scan", description: String(e) }));

/** Scan progress, or what the last scan wants the user to know. */
export function ScanBanner() {
  const scan = useUI((s) => s.scan);
  return (
    <>
      {scan ? <ScanProgressBanner key={scan.auto ? "auto" : "asked"} scan={scan} /> : <ScanNoticeBanner />}
      {!scan && <LookupBanner />}
      {!scan && <IndexBanner />}
      <CloudBanner />
      <WarningsBanner />
    </>
  );
}

/** Cancel the running scan: the banner says so at once, before the scan has wound down. */
export function cancelScan() {
  const s = useUI.getState();
  if (s.scanCancelling) return;
  s.setScanCancelling(true);
  api.scanCancel().catch((e) => {
    useUI.getState().setScanCancelling(false);
    toast({ tone: "error", title: "Couldn't stop the scan", description: String(e) });
  });
}

function ScanProgressBanner({ scan }: { scan: ScanProgress }) {
  const cancelling = useUI((s) => s.scanCancelling);
  // A scan nobody asked for is only worth a word when it takes a while.
  const [shown, setShown] = useState(!scan.auto);
  useEffect(() => {
    if (shown) return;
    const timer = setTimeout(() => setShown(true), 4000);
    return () => clearTimeout(timer);
  }, [shown]);
  const label = cancelling ? "Stopping the scan…" : scanLabel(scan);
  const indeterminate = cancelling || scan.phase === "walking" || !scan.total;
  // Which file is being worked on, on request (it changes too fast to read by default).
  const [showFile, setShowFile] = useState(false);
  if (!shown) return null;
  return (
    <div className="scan-banner-wrap">
      <div className="scan-banner" role="status" aria-live="polite">
        <Spinner size={14} />
        <span className="scan-banner__label">{label}</span>
        <IconButton
          size="sm"
          label={showFile ? "Hide which file is being read" : "Show which file is being read"}
          icon={<Info size={14} />}
          aria-pressed={showFile}
          onClick={() => setShowFile((v) => !v)}
        />
        <div className="scan-banner__bar">
          <ProgressBar value={indeterminate ? undefined : scan.done} max={scan.total || 1} size="sm" label="Scan progress" />
        </div>
        <Button size="sm" variant="ghost" onClick={cancelScan} disabled={cancelling}>
          {cancelling ? "Cancelling…" : "Cancel"}
        </Button>
      </div>
      {showFile && (
        <div className="scan-banner__file" title={scan.currentPath ?? undefined}>
          {scan.currentPath ?? "Between files…"}
        </div>
      )}
    </div>
  );
}

function ScanNoticeBanner() {
  const notice = useUI((s) => s.scanNotice);
  const setNotice = useUI((s) => s.setScanNotice);
  const root = useUI((s) => s.library?.root);
  if (!notice) return null;
  // Dismissing another notice leaves the online-only one (it has its own memory).
  const dismiss = () =>
    setNotice(notice.onlineOnly ? { ...notice, unreadable: 0, unreadablePaths: [], detailsUnreadable: 0, detailsUnreadablePaths: [], changedSinceScan: 0, parked: [], unavailableFolders: [], suspiciousVanish: false } : null);
  // Remembered per library: it only comes back when the number of online-only files changes.
  const dismissCloud = () => {
    if (root) dismissOnlineOnly(root, notice.onlineOnly);
    const rest = { ...notice, onlineOnly: 0, onlineOnlyPaths: [] };
    setNotice(rest.unreadable || rest.detailsUnreadable || rest.changedSinceScan || rest.unavailableFolders.length || rest.parked.length ? rest : null);
  };

  if (notice.suspiciousVanish) {
    return (
      <div className="notice notice--warning" role="alert">
        <CloudOff size={16} className="notice__icon" aria-hidden />
        <div className="notice__body">
          <strong>{plural(notice.vanished, "file")} seem to be gone</strong>
          <p>
            Usually this means a drive or sync folder isn’t connected, so Archivist left everything as it was. Connect it and scan again. If you removed these
            files on purpose, mark them as missing.
          </p>
          <div className="notice__actions">
            <Button size="sm" variant="secondary" onClick={() => (dismiss(), startScan())}>
              Scan again
            </Button>
            <Button size="sm" variant="ghost" onClick={() => (dismiss(), startScan(true))}>
              Mark them as missing
            </Button>
          </div>
        </div>
        <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismiss} />
      </div>
    );
  }
  const cloud = notice.onlineOnly > 0 ? onlineOnlyText(notice.onlineOnly) : null;
  return (
    <>
      {cloud && (
        <div className="notice" role="status">
          <Cloud size={16} className="notice__icon" aria-hidden />
          <div className="notice__body">
            <strong>{cloud.title}</strong>
            <p>{cloud.text}</p>
            {notice.onlineOnlyPaths.length > 0 && (
              <PathList paths={notice.onlineOnlyPaths} all={notice.onlineOnlyPaths.length === notice.onlineOnly} label="Show files" />
            )}
            <DownloadAllButton />
          </div>
          <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismissCloud} />
        </div>
      )}
      {notice.unavailableFolders.length > 0 && (
        <div className="notice notice--warning" role="status">
          <Unplug size={16} className="notice__icon" aria-hidden />
          <div className="notice__body">
            <strong>
              {notice.unavailableFolders.length === 1 ? `The folder “${notice.unavailableFolders[0]}” isn’t connected` : `${notice.unavailableFolders.length} folders of this library aren’t connected`}
            </strong>
            <p>
              {notice.unavailableFolders.length > 1 && `${notice.unavailableFolders.map((n) => `“${n}”`).join(", ")}. `}
              {notice.unavailableFolders.length > 1 ? "Their" : "Its"} items stay in the library, but their files can’t be opened. Connect the drive and scan again, or say where the folder is now.
            </p>
            <div className="notice__actions">
              <Button size="sm" variant="secondary" onClick={() => (dismiss(), startScan())}>
                Scan again
              </Button>
              {notice.unavailableFolders.map((n) => (
                <Button key={n} size="sm" variant="ghost" onClick={() => void locateFolder(n)}>
                  {notice.unavailableFolders.length === 1 ? "Locate…" : `Locate “${n}”…`}
                </Button>
              ))}
            </div>
          </div>
          <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismiss} />
        </div>
      )}
      {notice.unreadable > 0 && (
        <div className="notice" role="status">
          <FileWarning size={16} className="notice__icon" aria-hidden />
          <div className="notice__body">
            <strong>{plural(notice.unreadable, "file")} couldn’t be read</strong>
            <p>They were skipped; everything else is up to date. They may be open in another app, or still downloading.</p>
            {notice.unreadablePaths.length > 0 && <PathList paths={notice.unreadablePaths} all={notice.unreadablePaths.length === notice.unreadable} />}
          </div>
          <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismiss} />
        </div>
      )}
      {notice.changedSinceScan > 0 && (
        <div className="notice" role="status">
          <FileWarning size={16} className="notice__icon" aria-hidden />
          <div className="notice__body">
            <strong>{changedText(notice.changedSinceScan).title}</strong>
            <p>{changedText(notice.changedSinceScan).text}</p>
            <div className="notice__actions">
              <Button size="sm" variant="secondary" onClick={() => (dismiss(), startScan())}>
                Scan again
              </Button>
            </div>
          </div>
          <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismiss} />
        </div>
      )}
      {notice.detailsUnreadable > 0 && (
        <div className="notice" role="status">
          <FileWarning size={16} className="notice__icon" aria-hidden />
          <div className="notice__body">
            <strong>{detailsUnreadableText(notice.detailsUnreadable).title}</strong>
            <p>{detailsUnreadableText(notice.detailsUnreadable).text}</p>
            {notice.detailsUnreadablePaths.length > 0 && (
              <FileReasonList files={notice.detailsUnreadablePaths} all={notice.detailsUnreadablePaths.length === notice.detailsUnreadable} />
            )}
          </div>
          <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismiss} />
        </div>
      )}
      {notice.parked.length > 0 && (
        <div className="notice" role="status">
          <FileWarning size={16} className="notice__icon" aria-hidden />
          <div className="notice__body">
            <strong>
              {plural(notice.parked.length, "file")} {notice.parked.length === 1 ? "is" : "are"} waiting under a temporary name
            </strong>
            <p>
              An organize that didn’t finish left {notice.parked.length === 1 ? "it" : "them"} there. Nothing was lost: finish that organize or put everything back from
              History, or rename {notice.parked.length === 1 ? "the file" : "the files"} yourself.
            </p>
            <PathList paths={notice.parked} all />
          </div>
          <IconButton label="Dismiss" icon={<X size={14} />} size="sm" onClick={dismiss} />
        </div>
      )}
    </>
  );
}

/** Files with what went wrong for each, and a way to find each one on disk. */
function FileReasonList({ files, all }: { files: { path: string; reason: string }[]; all: boolean }) {
  const reveal = (path: string) => api.revealPath(path).catch((e) => toast({ tone: "error", title: "Couldn’t show the file", description: String(e) }));
  return (
    <details className="notice__details">
      <summary>{all ? "Show the files" : `Show the files (the first ${files.length.toLocaleString()})`}</summary>
      <ul role="list" className="notice__files">
        {files.map((f) => (
          <li key={f.path} className="notice__file">
            <span className="notice__file-text">
              <span className="mono">{showPath(f.path)}</span>
              <span className="notice__file-reason">{f.reason}</span>
            </span>
            <IconButton label="Show in folder" icon={<FolderSearch size={14} />} size="sm" onClick={() => void reveal(f.path)} />
          </li>
        ))}
      </ul>
    </details>
  );
}

function PathList({ paths, all, label }: { paths: string[]; all: boolean; label?: string }) {
  return (
    <details className="notice__details">
      <summary>{label ? (all ? label : `${label} (the first ${paths.length.toLocaleString()})`) : `Show ${all ? "them" : "some of them"}`}</summary>
      <ul role="list">
        {paths.map((p) => (
          <li key={p} className="mono">
            {showPath(p)}
          </li>
        ))}
      </ul>
    </details>
  );
}

export function warningText(w: LibraryWarning): { icon: JSX.Element; title: string; text: string } | null {
  const icon = (I: typeof CloudOff) => <I size={16} className="notice__icon" aria-hidden />;
  switch (w.kind) {
    case "sync-folder":
      return {
        icon: icon(CloudOff),
        title: "This library is in a sync folder",
        text: "That works, but open it on one computer at a time, and let syncing finish before you open it somewhere else.",
      };
    case "network-share":
      return { icon: icon(Network), title: "This library is on a network drive", text: "Archivist is a little slower here. Open it from one computer at a time." };
    case "conflict-copy":
      return {
        icon: icon(Copy),
        title: "Your sync service made a second copy of Archivist’s records",
        text: `Archivist is using this computer’s copy. Changes made on another computer may be in .archivist/${w.file}.`,
      };
    case "took-over":
      return {
        icon: icon(MonitorSmartphone),
        title: `${w.host} had this library open`,
        text: `It was last active ${relativeTime(new Date(w.since * 1000).toISOString())}, so this computer took over. If ${w.host} is still using it, close it there.`,
      };
    case "not-closed-cleanly":
      return { icon: icon(Info), title: "Archivist didn’t close properly last time", text: "Nothing was lost. Archivist is checking your files to make sure everything is in order." };
    case "snapshot-failed":
      return {
        icon: icon(Info),
        title: "Archivist couldn’t make today’s backup of its records",
        text: `Your library opened as usual; Archivist tries again next time. (${w.detail})`,
      };
    case "restore-recovered":
      return { icon: icon(Info), title: "A backup restore was interrupted last time", text: "Archivist finished it or put things back as they were. Nothing was lost." };
    default:
      // A note this version doesn't know yet: say nothing rather than something wrong.
      return null;
  }
}

/** Location warnings are remembered per library once dismissed; the others are about this opening only. */
const lasting = (w: LibraryWarning) => w.kind === "sync-folder" || w.kind === "network-share";
const dismissKey = (root: string, kind: string) => `archivist.warning.${kind}.${root}`;

/** Calm, dismissible notes about the library found when it was opened (D2). */
function WarningsBanner() {
  const library = useUI((s) => s.library);
  const [dismissed, setDismissed] = useState<Set<string>>(() => {
    const out = new Set<string>();
    try {
      for (const w of library?.warnings ?? []) if (lasting(w) && localStorage.getItem(dismissKey(library!.root, w.kind)) === "1") out.add(w.kind);
    } catch {
      /* ignore */
    }
    return out;
  });
  if (!library) return null;
  const shown = library.warnings.filter((w) => !dismissed.has(w.kind));
  if (!shown.length) return null;
  const dismiss = (w: LibraryWarning) => {
    if (lasting(w))
      try {
        localStorage.setItem(dismissKey(library.root, w.kind), "1");
      } catch {
        /* ignore */
      }
    setDismissed((d) => new Set([...d, w.kind]));
  };
  return (
    <>
      {shown.map((w) => {
        const t = warningText(w);
        if (!t) return null;
        return (
          <div key={w.kind} className="notice" role="note">
            {t.icon}
            <div className="notice__body">
              <strong>{t.title}</strong>
              <p>{t.text}</p>
            </div>
            <IconButton label="Got it" icon={<X size={14} />} size="sm" onClick={() => dismiss(w)} />
          </div>
        );
      })}
    </>
  );
}
