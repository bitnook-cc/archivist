import { Pause, Play } from "lucide-react";
import { useState } from "react";
import { api, type IndexEntry, type IndexOverview } from "../../api";
import { formatBytes, plural, relativeTime } from "../../lib/format";
import { invalidateIndexes, minutesText, pagesText, useIndexing, useIndexList, useIndexOverview } from "../../state/indexing";
import { Button, Dialog, Loading, ProgressBar, toast } from "../../ui";

/**
 * Settings › Search inside files (docs/indexing.md §2.1, §4.6): the switch for this library on
 * this computer with an honest estimate, how far reading has come, and the space search indexes
 * take on this computer. Changes apply right away (they are not part of the settings draft).
 */
export function SearchPane({ spaceOnly = false }: { /** A library without text to search: only the space other libraries use. */ spaceOnly?: boolean }) {
  const overview = useIndexOverview();
  if (spaceOnly)
    return (
      <div className="pane">
        <header className="pane__head">
          <h2>Search indexes</h2>
          <p>Your other libraries keep the text of their files on this computer to search it. Videos have none.</p>
        </header>
        <Space />
      </div>
    );
  return (
    <div className="pane">
      <header className="pane__head">
        <h2>Search inside files</h2>
        <p>
          Lets you search the text of your PDFs and eBooks and jump to the page. Archivist reads each file once, in the background, and keeps the text on
          this computer. Nothing leaves your computer.
        </p>
      </header>
      {overview.isLoading ? (
        <Loading />
      ) : overview.isError || !overview.data ? (
        <p className="muted">Couldn’t read the search index: {String(overview.error)}</p>
      ) : (
        <Switch o={overview.data} />
      )}
      <Space />
    </div>
  );
}

const fail = (title: string) => (e: unknown) => toast({ tone: "error", title, description: String(e) });

function Estimate({ o }: { o: IndexOverview }) {
  const e = o.estimate;
  if (!e.files) return <p className="search-pane__estimate">There are no PDFs or eBooks on this computer in this library yet.</p>;
  return (
    <p className="search-pane__estimate">
      About <strong>{plural(e.pages, "page")}</strong> in <strong>{plural(e.files, "file")}</strong> · up to <strong>{formatBytes(e.bytes)}</strong> and
      roughly <strong>{minutesText(e.minutes)}</strong>.
    </p>
  );
}

function Switch({ o }: { o: IndexOverview }) {
  const live = useIndexing((s) => s.progress);
  const [busy, setBusy] = useState(false);
  const [askOff, setAskOff] = useState(false);
  const change = async (on: boolean, deleteIndex?: boolean) => {
    setBusy(true);
    try {
      await api.indexSetEnabled(on, deleteIndex);
      if (on) useIndexing.getState().setPrompt(false);
      else useIndexing.getState().setProgress(null);
      setAskOff(false);
      invalidateIndexes();
    } catch (e) {
      fail("Couldn’t change that")(e);
    } finally {
      setBusy(false);
    }
  };
  const progress = live ?? o.progress;
  const done = progress ? progress.pagesDone : o.pagesDone;
  const total = progress ? progress.pagesTotal : o.pagesTotal;
  const paused = progress?.paused ?? o.paused;
  const reading = !!progress && progress.phase !== "waiting";

  if (!o.enabled) {
    return (
      <div className="field">
        <Estimate o={o} />
        {o.exists && <p className="field__hint">The text read earlier is kept ({formatBytes(o.bytes)}), so search comes back as soon as you turn this on.</p>}
        <div>
          <Button variant="primary" onClick={() => change(true)} loading={busy} disabled={!o.estimate.files && !o.exists}>
            Turn on
          </Button>
        </div>
      </div>
    );
  }
  return (
    <div className="field">
      <span className="field__label">On for this library on this computer</span>
      <div className="search-pane__status" role="status">
        <span>
          {reading ? (paused ? "Paused · " : "Reading · ") : ""}
          {pagesText(done, total)} read
          {o.bytes > 0 && <span className="muted"> · {formatBytes(o.bytes)}</span>}
        </span>
        {reading && <ProgressBar value={done} max={Math.max(1, total)} size="sm" label="Pages read" />}
      </div>
      <ul role="list" className="search-pane__notes">
        {progress?.phase === "waiting" && <li>Another Archivist window or the command line is reading this library right now. This one waits.</li>}
        {o.onlineOnlyWaiting > 0 && <li>{plural(o.onlineOnlyWaiting, "file")} {o.onlineOnlyWaiting === 1 ? "waits" : "wait"} until {o.onlineOnlyWaiting === 1 ? "it is" : "they are"} on this computer. Archivist never downloads files to read them.</li>}
        {o.looksScanned > 0 && <li>{plural(o.looksScanned, "book")} {o.looksScanned === 1 ? "looks" : "look"} scanned. Their pages are pictures, so their text can’t be searched yet.</li>}
        {o.noRenderer && <li>PDFs wait: this copy of Archivist can’t read PDF pages. eBooks are read as usual.</li>}
        {o.copyOf && <li>This library is a copy of the one at {o.copyOf}. It has its own search index.</li>}
      </ul>
      <div className="search-pane__actions">
        {reading && (
          <Button
            variant="secondary"
            icon={paused ? <Play size={14} /> : <Pause size={14} />}
            onClick={() =>
              api
                .indexPause(!paused)
                .then(() => progress && useIndexing.getState().setProgress({ ...progress, paused: !paused }))
                .catch(fail("Couldn’t change that"))
            }
          >
            {paused ? "Resume" : "Pause"}
          </Button>
        )}
        <Button variant="secondary" onClick={() => setAskOff(true)} disabled={busy}>
          Turn off…
        </Button>
      </div>
      <Dialog
        open={askOff}
        onOpenChange={setAskOff}
        size="sm"
        title="Turn off search inside files?"
        description="Archivist stops reading the text of your books."
        footer={
          <>
            <Button variant="ghost" onClick={() => setAskOff(false)}>
              Cancel
            </Button>
            <div className="spacer" />
            <Button variant="secondary" onClick={() => change(false, true)} disabled={busy}>
              {o.bytes > 0 ? `Delete it (frees ${formatBytes(o.bytes)})` : "Delete it"}
            </Button>
            <Button variant="primary" onClick={() => change(false, false)} disabled={busy} data-autofocus>
              Keep the text
            </Button>
          </>
        }
      >
        <p>
          <strong>Keep the text</strong> and search comes back instantly if you turn it on again. <strong>Delete it</strong> to free the space; the files are
          read again if you turn it back on.
        </p>
      </Dialog>
    </div>
  );
}

/** Space used by all search indexes on this computer, with Delete (one or all) and "Delete unused text now". */
function Space() {
  const list = useIndexList();
  const overview = useIndexOverview();
  const [confirm, setConfirm] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const remove = async (entry: IndexEntry | null) => {
    setBusy(true);
    try {
      const out = await api.indexesDelete(entry?.folder);
      if (!entry || entry.current) useIndexing.getState().setProgress(null);
      toast({
        tone: "success",
        title: entry ? "Search index deleted" : "Search indexes deleted",
        description: `${formatBytes(out.bytes)} freed.${out.busy ? ` ${plural(out.busy, "index", "indexes")} in use right now stayed.` : ""}`,
      });
    } catch (e) {
      fail("Couldn’t delete that")(e);
    } finally {
      setConfirm(null);
      setBusy(false);
      invalidateIndexes();
    }
  };
  const purge = async () => {
    setBusy(true);
    try {
      const n = await api.indexPurgeUnused();
      toast({ tone: "success", title: n ? `Removed the text of ${plural(n, "file")}` : "Nothing to remove", description: n ? undefined : "All the text kept belongs to files in this library." });
    } catch (e) {
      fail("Couldn’t remove the text")(e);
    } finally {
      setBusy(false);
      invalidateIndexes();
    }
  };
  const entries = list.data?.indexes ?? [];
  return (
    <div className="field">
      <span className="field__label">Space on this computer</span>
      {list.isLoading ? (
        <Loading />
      ) : !entries.length ? (
        <p className="muted">No search indexes on this computer.</p>
      ) : (
        <>
          <p className="search-pane__estimate">
            Search indexes use <strong>{formatBytes(list.data?.totalBytes ?? 0)}</strong> on this computer.
          </p>
          <ul role="list" className="rules">
            {entries.map((e) => (
              <li key={e.folder} className="rule search-pane__index">
                <span className="search-pane__index-text">
                  <span>
                    {e.name ?? "A library Archivist no longer knows"}
                    {e.current && <span className="muted"> · this library</span>}
                  </span>
                  <span className="muted search-pane__index-meta">
                    {formatBytes(e.bytes)}
                    {e.lastOpened && ` · opened ${relativeTime(e.lastOpened)}`}
                    {!e.rootExists && " · folder not found"}
                  </span>
                </span>
                {confirm === e.folder ? (
                  <span className="backup__confirm">
                    <Button size="sm" variant="ghost" onClick={() => setConfirm(null)}>
                      Cancel
                    </Button>
                    <Button size="sm" variant="danger" loading={busy} onClick={() => remove(e)}>
                      Delete
                    </Button>
                  </span>
                ) : (
                  <Button size="sm" variant="secondary" disabled={busy} onClick={() => setConfirm(e.folder)} aria-label={`Delete the search index of ${e.name ?? "this library"}`}>
                    Delete…
                  </Button>
                )}
              </li>
            ))}
          </ul>
          <div className="search-pane__actions">
            {confirm === "*" ? (
              <span className="backup__confirm">
                <span className="muted">Delete all search indexes?</span>
                <Button size="sm" variant="ghost" onClick={() => setConfirm(null)}>
                  Cancel
                </Button>
                <Button size="sm" variant="danger" loading={busy} onClick={() => remove(null)}>
                  Delete all
                </Button>
              </span>
            ) : (
              <Button size="sm" variant="secondary" disabled={busy} onClick={() => setConfirm("*")}>
                Delete all…
              </Button>
            )}
            {overview.data?.exists && (
              <Button size="sm" variant="ghost" disabled={busy} onClick={purge}>
                Delete unused text now
              </Button>
            )}
          </div>
          <p className="field__hint">
            Deleting an index turns search inside files off for that library; its files are read again if you turn it back on. The text of files that left
            this library is kept for 30 days, in case a drive was only unplugged. Indexes of libraries you haven’t opened for 90 days are deleted by
            themselves.
          </p>
        </>
      )}
    </div>
  );
}
