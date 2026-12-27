import { Check, Paperclip, Undo2 } from "lucide-react";
import type { AttachmentProposal } from "../../api";
import { useAttachmentDecide } from "../../api/queries";
import { BUSY_HINT, useBusy } from "../../state/store";
import { Button, EmptyState, toast, Truncate } from "../../ui";
import { showPath } from "../../lib/format";

/**
 * Files that turned up later next to items you already placed (a map pack beside an adventure).
 * Added ones were joined to their item and can be split off again; offered ones belong to an item
 * you grouped by hand, so Archivist asks first.
 */
export function LateFiles({ files }: { files: AttachmentProposal[] }) {
  if (!files.length)
    return (
      <EmptyState icon={<Paperclip size={26} />} title="No added files to check">
        When a new file turns up next to an item you already placed, such as maps beside an adventure, it shows up here.
      </EmptyState>
    );
  return (
    <div className="ntags">
      <p className="ntags__intro">
        These files turned up next to items you already placed. Check that they belong there. Nothing moves on disk until you organize.
      </p>
      <ul role="list" className="ntags__list">
        {files.map((f) => (
          <LateFileRow key={f.hash} f={f} />
        ))}
      </ul>
    </div>
  );
}

const fileName = (path: string) => path.split("/").pop() || path;

function LateFileRow({ f }: { f: AttachmentProposal }) {
  const decide = useAttachmentDecide();
  const scanning = useBusy();
  const busy = scanning || decide.isPending;
  const added = f.state === "added";
  const run = (keep: boolean) =>
    decide.mutate(
      { hash: f.hash, keep },
      {
        onError: (e) => toast({ tone: "error", title: "Couldn't save that", description: String(e) }),
        onSuccess: () => {
          if (!keep) toast({ title: added ? `“${fileName(f.path)}” is an item of its own now` : `Kept “${fileName(f.path)}” separate` });
        },
      },
    );
  return (
    <li className="ntag card" title={scanning ? BUSY_HINT : undefined}>
      <div className="ntag__icon"><Paperclip size={16} /></div>
      <div className="ntag__main">
        <div className="ntag__title">
          <strong className="mono">
            <Truncate>{fileName(f.path)}</Truncate>
          </strong>
        </div>
        <p className="ntag__meta">
          {added ? <>Added to <strong>{f.itemTitle}</strong></> : <>Belongs with <strong>{f.itemTitle}</strong>?</>}
          {" · "}
          <span className="mono">{showPath(f.path)}</span>
        </p>
      </div>
      <div className="ntag__actions">
        <Button size="sm" variant="ghost" icon={<Undo2 size={14} />} disabled={busy} onClick={() => run(false)}>
          {added ? "Undo" : "Keep separate"}
        </Button>
        <Button size="sm" variant="secondary" icon={<Check size={14} />} disabled={busy} onClick={() => run(true)}>
          {added ? "Looks right" : "Add to item"}
        </Button>
      </div>
    </li>
  );
}
