import { FileSearch, Pause, Play, X } from "lucide-react";
import { useState } from "react";
import { api, type IndexProgress } from "../../api";
import { formatBytes } from "../../lib/format";
import { invalidateIndexes, minutesText, pagesText, useIndexing, useIndexOverview } from "../../state/indexing";
import { useUI } from "../../state/store";
import { Button, IconButton, ProgressBar, toast } from "../../ui";

/** The calm line while the text of the books is read, or the one-time prompt. */
export function IndexBanner() {
  const progress = useIndexing((s) => s.progress);
  const prompt = useIndexing((s) => s.prompt);
  if (prompt) return <IndexPrompt />;
  return progress ? <IndexLine p={progress} /> : null;
}

/** What the line says, or null when it stays out of sight (waiting for the app or another Archivist). */
export function indexLine(p: IndexProgress): string | null {
  // A scan, Organize or look-up shows its own progress; this one waits quietly behind it.
  if (p.heldBy || p.phase === "waiting") return null;
  const pages = p.pagesTotal ? ` ${pagesText(p.pagesDone, p.pagesTotal)}` : "";
  if (p.paused) return `Reading the text of your books is paused.${pages}`;
  if (p.phase === "checking") return "Getting ready to read the text of your books…";
  return `Reading the text of your books…${pages}`;
}

function IndexLine({ p }: { p: IndexProgress }) {
  const label = indexLine(p);
  const [busy, setBusy] = useState(false);
  if (!label) return null;
  const toggle = async () => {
    setBusy(true);
    try {
      await api.indexPause(!p.paused);
      // The pass says so with its next event; show it right away.
      useIndexing.getState().setProgress({ ...p, paused: !p.paused, phase: p.paused ? "reading" : "paused" });
    } catch (e) {
      toast({ tone: "error", title: "Couldn’t change that", description: String(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="index-line" role="status" aria-live="polite">
      <FileSearch size={14} aria-hidden />
      <span className="index-line__label">{label}</span>
      {p.pagesTotal > 0 && (
        <div className="index-line__bar">
          <ProgressBar value={p.pagesDone} max={p.pagesTotal} size="sm" label="Reading the text of your books" />
        </div>
      )}
      <Button size="sm" variant="ghost" icon={p.paused ? <Play size={13} /> : <Pause size={13} />} onClick={toggle} disabled={busy}>
        {p.paused ? "Resume" : "Pause"}
      </Button>
    </div>
  );
}

/** "Also make the text of your books searchable?" — once per library on this computer. */
function IndexPrompt() {
  const overview = useIndexOverview();
  const setPrompt = useIndexing((s) => s.setPrompt);
  const openSettings = useUI((s) => s.openSettings);
  const [busy, setBusy] = useState(false);
  const e = overview.data?.estimate;
  const answer = async (on: boolean) => {
    setBusy(true);
    try {
      if (on) await api.indexSetEnabled(true);
      else await api.indexDismissPrompt();
      setPrompt(false);
      invalidateIndexes();
    } catch (err) {
      toast({ tone: "error", title: "Couldn’t change that", description: String(err) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="notice" role="status">
      <FileSearch size={16} className="notice__icon" aria-hidden />
      <div className="notice__body">
        <strong>Also make the text of your books searchable?</strong>
        <p>
          Archivist can read your PDFs and eBooks once, in the background, so you can search inside them and jump to the page. The text stays on this
          computer.
          {e && e.pages > 0 && (
            <>
              {" "}
              About {e.pages.toLocaleString()} pages · up to {formatBytes(e.bytes)} and roughly {minutesText(e.minutes)}.
            </>
          )}
        </p>
        <div className="notice__actions">
          <Button size="sm" variant="primary" onClick={() => answer(true)} disabled={busy}>
            Turn on
          </Button>
          <Button size="sm" variant="ghost" onClick={() => answer(false)} disabled={busy}>
            Not now
          </Button>
          <Button size="sm" variant="ghost" onClick={() => openSettings("search")}>
            More about this…
          </Button>
        </div>
      </div>
      <IconButton label="Not now" icon={<X size={14} />} size="sm" onClick={() => answer(false)} disabled={busy} />
    </div>
  );
}
