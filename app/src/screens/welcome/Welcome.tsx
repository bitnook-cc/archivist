import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ChevronRight, FolderOpen, Plus, Unplug, X } from "lucide-react";
import { useState } from "react";
import { api, type RecentLibrary } from "../../api";
import { keys, useRecent, useVersion } from "../../api/queries";
import { openLibraryAt } from "../../state/openFlow";
import { relativeTime, plural } from "../../lib/format";
import { presetMeta } from "../../lib/presets";
import { useUI } from "../../state/store";
import { Button, Truncate } from "../../ui";
import { UpdateNotice } from "../UpdateNotice";
import { CreateLibrarySheet } from "./CreateLibrarySheet";
import { ForgetLibraryDialog, startForget, type Forgetting } from "./ForgetLibrary";
import logo from "../../../app-icon.svg";
import "./welcome.css";

const STEPS = [
  { title: "Choose a folder", text: "Point Archivist at your comics, game books or documents." },
  { title: "Find anything", text: "Archivist lists every file and makes titles and the text inside books searchable." },
  { title: "Organize, if you like", text: "Let Archivist suggest tidy folders and move files there. You can always undo." },
];

export function Welcome() {
  const openSheet = useUI((s) => s.openSheet);
  const sheet = useUI((s) => s.sheet);
  const recent = useRecent();
  const version = useVersion();
  const qc = useQueryClient();
  const remove = (root: string) =>
    api
      .libraryRecentRemove(root)
      .then(() => qc.invalidateQueries({ queryKey: keys.recent }))
      .catch(() => undefined);
  // A library with a search index on this computer: offer to delete that too.
  const [forgetting, setForgetting] = useState<Forgetting | null>(null);
  const forget = (r: RecentLibrary) => void startForget(r, remove).then(setForgetting);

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
          <img src={logo} alt="" className="welcome__logo" width={88} height={88} />
          <h1>Welcome to Archivist</h1>
          <p>A library manager for your comics, game books, movies and documents.</p>
        </header>

        <div className="welcome__actions">
          <Button variant="primary" size="lg" icon={<Plus size={17} />} onClick={() => openSheet("create")} className="welcome__cta">
            Create a library
          </Button>
          <Button variant="ghost" size="lg" icon={<FolderOpen size={17} />} onClick={openExisting} loading={open.isPending}>
            Open existing…
          </Button>
        </div>

        {recents.length > 0 ? (
          <section className="welcome__recent" aria-labelledby="recent-h">
            <h2 id="recent-h">Recent libraries</h2>
            <ul role="list">
              {recents.map((r) => {
                const Icon = presetMeta(r.kind).icon;
                return (
                  <li key={r.root} className={["recent-row", !r.available && "is-unavailable"].filter(Boolean).join(" ")}>
                    <button type="button" className="recent" onClick={() => open.mutate(r.root)} disabled={open.isPending}>
                      <span className="recent__icon" aria-hidden>{r.available ? <Icon size={18} /> : <Unplug size={18} />}</span>
                      <span className="recent__text">
                        <Truncate className="recent__name">{r.name}</Truncate>
                        <Truncate className="recent__path">{r.available ? r.root : `Not connected · ${r.root}`}</Truncate>
                      </span>
                      <span className="recent__meta">
                        {r.itemCount != null && <span>{plural(r.itemCount, "item")}</span>}
                        <span>{relativeTime(r.openedAt)}</span>
                      </span>
                      <ChevronRight size={16} className="recent__chevron" aria-hidden />
                    </button>
                    {!r.available && (
                      <button type="button" className="recent__forget icon-btn icon-btn--sm icon-btn--ghost" aria-label={`Remove ${r.name} from this list`} title="Remove from this list" onClick={() => forget(r)}>
                        <X size={14} />
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          </section>
        ) : (
          recent.isSuccess && (
            <ol className="welcome__steps" aria-label="How it works">
              {STEPS.map((s, i) => (
                <li key={s.title}>
                  <span className="welcome__step-n" aria-hidden>{i + 1}</span>
                  <strong>{s.title}</strong>
                  <span>{s.text}</span>
                </li>
              ))}
            </ol>
          )
        )}

        <div className="welcome__update">
          <UpdateNotice />
        </div>
        <footer className="welcome__footer">
          {version.data ? `Version ${version.data}` : " "}
          {api.kind === "mock" && " · Demo data"}
        </footer>
      </div>
      <CreateLibrarySheet open={sheet === "create"} onOpenChange={(o) => openSheet(o ? "create" : null)} />
      <ForgetLibraryDialog forgetting={forgetting} onClose={() => setForgetting(null)} remove={remove} />
    </div>
  );
}
