import { ExternalLink } from "lucide-react";
import { api } from "../../api";
import { useItem } from "../../api/queries";
import { coverSeed, formatBytes, itemSubtitle } from "../../lib/format";
import { useUI } from "../../state/store";
import { Button, Cover, Dialog, Loading, toast } from "../../ui";

/** Space-bar preview. Placeholder until first-page rendering lands in the core. */
export function QuickPreview() {
  const sheet = useUI((s) => s.sheet);
  const openSheet = useUI((s) => s.openSheet);
  const uid = useUI((s) => s.selectedUid);
  const item = useItem(sheet === "preview" ? uid : null);
  const it = item.data;
  const main = it?.files.find((f) => f.preferred) ?? it?.files[0];
  return (
    <Dialog
      open={sheet === "preview"}
      onOpenChange={(o) => openSheet(o ? "preview" : null)}
      size="sm"
      title={it?.title ?? "Preview"}
      description={it ? itemSubtitle(it) || undefined : undefined}
      footer={
        <>
          <span className="preview__hint">Press <kbd>Space</kbd> to close</span>
          <div className="spacer" />
          <Button variant="primary" icon={<ExternalLink size={15} />} disabled={!main} onClick={() => main && api.openPath(main.path).catch((e) => toast({ tone: "error", title: "Couldn't open the file", description: String(e) }))}>
            Open
          </Button>
        </>
      }
    >
      {!it ? (
        <Loading />
      ) : (
        <div className="preview">
          <div className="preview__cover">
            <Cover title={it.title} seed={coverSeed(it)} thumb={it.thumb} size="lg" />
          </div>
          {main && (
            <p className="preview__meta">
              {main.path.split("/").pop()} · {formatBytes(main.size)}
            </p>
          )}
        </div>
      )}
    </Dialog>
  );
}
