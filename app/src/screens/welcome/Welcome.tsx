import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ChevronRight, FolderOpen, Plus, Unplug, X } from "lucide-react";
import { api } from "../../api";
import { keys, useRecent, useVersion } from "../../api/queries";
import { openLibraryAt } from "../../state/openFlow";
import { relativeTime, plural } from "../../lib/format";
import { presetMeta } from "../../lib/presets";
import { useUI } from "../../state/store";
import { Spinner, Truncate } from "../../ui";
import { CreateLibrarySheet } from "./CreateLibrarySheet";
import logo from "../../../app-icon.svg";
import "./welcome.css";

export function Welcome() {
  const openSheet = useUI((s) => s.openSheet);
  const sheet = useUI((s) => s.sheet);
  const recent = useRecent();
  const version = useVersion();
  const qc = useQueryClient();
  const forget = (root: string) =>
    api
      .libraryRecentRemove(root)
      .then(() => qc.invalidateQueries({ queryKey: keys.recent }))
      .catch(() => undefined);

  const open = useMutation({
    mutationFn: (root: string) => openLibraryAt(root),
    // A drive may have been unplugged meanwhile: refresh the list either way.
    onSettled: () => qc.invalidateQueries({ queryKey: keys.recent }),
  });

  async function openExisting() {
    const dir = await api.pickFolder("Open a library folder");
    if (dir) open.mutate(dir);
  }

  const recents = recent.data ?? [];

  return (
    <div className="welcome">
      <div className="welcome__inner">
        <header className="welcome__hero">
          <img src={logo} alt="" className="welcome__logo" width={72} height={72} />
          <h1>Welcome to Archivist</h1>
          <p className="muted">Bring order to your comics, game books and documents.</p>
        </header>

        <div className="welcome__actions">
          <button type="button" className="welcome__action welcome__action--primary" onClick={() => openSheet("create")}>
            <span className="welcome__action-icon"><Plus size={22} /></span>
            <span className="welcome__action-text">
              <strong>Create a library</strong>
              <span>Choose a folder and Archivist will sort out what’s inside.</span>
            </span>
          </button>
          <button type="button" className="welcome__action" onClick={openExisting} disabled={open.isPending}>
            <span className="welcome__action-icon">{open.isPending ? <Spinner size={20} /> : <FolderOpen size={22} />}</span>
            <span className="welcome__action-text">
              <strong>Open a library</strong>
              <span>Pick a folder you’ve already set up with Archivist.</span>
            </span>
          </button>
        </div>

        {recents.length > 0 && (
          <section className="welcome__recent" aria-labelledby="recent-h">
            <h2 id="recent-h">Recent</h2>
            <ul role="list">
              {recents.map((r) => {
                const Icon = presetMeta(r.kind).icon;
                return (
                  <li key={r.root} className={["recent-row", !r.available && "is-unavailable"].filter(Boolean).join(" ")}>
                    <button type="button" className="recent" onClick={() => open.mutate(r.root)} disabled={open.isPending}>
                      <span className="recent__icon">{r.available ? <Icon size={18} /> : <Unplug size={18} />}</span>
                      <span className="recent__text">
                        <Truncate className="recent__name">{r.name}</Truncate>
                        <Truncate className="recent__path">{r.available ? r.root : `Not connected · ${r.root}`}</Truncate>
                      </span>
                      <span className="recent__meta">
                        {r.itemCount != null && <span>{plural(r.itemCount, "item")}</span>}
                        <span>{relativeTime(r.openedAt)}</span>
                      </span>
                      <ChevronRight size={16} className="recent__chevron" />
                    </button>
                    {!r.available && (
                      <button type="button" className="recent__forget icon-btn icon-btn--sm icon-btn--ghost" aria-label={`Remove ${r.name} from this list`} title="Remove from this list" onClick={() => forget(r.root)}>
                        <X size={14} />
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          </section>
        )}

        <footer className="welcome__footer">
          {version.data ? `Version ${version.data}` : " "}
          {api.kind === "mock" && " · Demo data"}
        </footer>
      </div>
      <CreateLibrarySheet open={sheet === "create"} onOpenChange={(o) => openSheet(o ? "create" : null)} />
    </div>
  );
}
