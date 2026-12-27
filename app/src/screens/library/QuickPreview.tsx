import { useItem } from "../../api/queries";
import { basename, coverSeed, detailRows, formatBadge, formatBytes, itemLabel } from "../../lib/format";
import { useUI } from "../../state/store";
import { Button, Cover, Dialog, Loading } from "../../ui";
import { openAction, openItem } from "./openItem";

/** Facts shown at most: a glance, not all of Details. */
const FACTS = 7;

/** Space-bar preview: the cover, the main facts, and the same button as in Details. */
export function QuickPreview() {
  const sheet = useUI((s) => s.sheet);
  const openSheet = useUI((s) => s.openSheet);
  const uid = useUI((s) => s.selectedUid);
  const library = useUI((s) => s.library);
  const item = useItem(sheet === "preview" ? uid : null);
  const it = item.data;
  const main = it?.files.find((f) => f.preferred) ?? it?.files[0];
  const action = it && openAction(it);
  const label = it && itemLabel(it, library?.kind);
  const types = it && formatBadge(it.formats);
  const quality = it?.facts?.quality;
  const facts = it
    ? [
        ...detailRows(it.details, library?.levels ?? [], library?.kind),
        ...(quality && !it.details?.quality ? [{ key: "quality", label: "Quality", value: quality }] : []),
        ...(types ? [{ key: "type", label: "File type", value: types.label }] : []),
      ].slice(0, FACTS)
    : [];
  return (
    <Dialog
      open={sheet === "preview"}
      onOpenChange={(o) => openSheet(o ? "preview" : null)}
      size="sm"
      title={label?.title ?? "Preview"}
      description={label?.subtitle || undefined}
      footer={
        <>
          <span className="preview__hint">
            Press <kbd>Space</kbd> to close
          </span>
          <div className="spacer" />
          <Button
            variant="primary"
            icon={action?.icon}
            title={it?.onlineOnly ? action?.offline : action?.hint}
            disabled={!it || !main || it.missing || it.onlineOnly}
            data-autofocus
            onClick={() => {
              if (!it) return;
              openSheet(null);
              openItem(it);
            }}
          >
            {action?.label ?? "Open"}
          </Button>
        </>
      }
    >
      {!it ? (
        <Loading />
      ) : (
        <div className="preview">
          <div className="preview__cover">
            <Cover title={it.title} seed={coverSeed(it)} cover={it} size="lg" />
          </div>
          {facts.length > 0 && (
            <dl className="insp__fields preview__facts">
              {facts.map((f) => (
                <div key={f.key}>
                  <dt>{f.label}</dt>
                  <dd>{f.value}</dd>
                </div>
              ))}
            </dl>
          )}
          {main && (
            <p className="preview__meta">
              {basename(main.path)} · {formatBytes(main.size)}
            </p>
          )}
        </div>
      )}
    </Dialog>
  );
}
