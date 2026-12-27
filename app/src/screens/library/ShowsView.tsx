// The start page of a TV library: what to watch next, and its shows with how much is left.
import { Check, CheckCheck, Play, Tv, Undo2 } from "lucide-react";
import type { Show } from "../../api";
import { useShows } from "../../api/queries";
import { plural } from "../../lib/format";
import { markReading } from "../../state/reader";
import { useUI } from "../../state/store";
import { Button, ContextMenu, Cover, EmptyState, Loading, Truncate, type MenuEntry } from "../../ui";
import { openItem } from "./openItem";

export const OTHER_VIDEOS = "Other videos";
export const showName = (s: Pick<Show, "name">) => s.name || OTHER_VIDEOS;

/** "3 to watch", "All watched", or how many episodes there are when none was watched. */
export function leftText(s: Pick<Show, "episodes" | "watched" | "watching">): string {
  if (s.watched >= s.episodes) return "All watched";
  return s.watched + s.watching > 0 ? `${s.episodes - s.watched} to watch` : plural(s.episodes, "episode");
}

export function ShowsView({ empty }: { empty: JSX.Element }) {
  const shows = useShows();
  const go = useUI((s) => s.go);
  if (shows.isLoading) return <Loading label="Loading shows…" />;
  if (shows.isError)
    return (
      <EmptyState icon={<Tv size={26} />} title="Couldn’t load the shows" action={<Button onClick={() => shows.refetch()}>Try again</Button>}>
        {String(shows.error)}
      </EmptyState>
    );
  const list = shows.data ?? [];
  if (!list.length) return empty;
  const next = list.filter((s) => s.next);
  const open = (s: Show) => go({ kind: "show", key: s.key, name: showName(s) });
  const entries = (el: HTMLElement): MenuEntry[] | null => {
    const key = el.closest<HTMLElement>("[data-show]")?.dataset.show;
    const s = list.find((x) => x.key === key);
    if (!s) return null;
    return [
      { label: "Show episodes", icon: <Tv size={15} />, onSelect: () => open(s) },
      ...(s.watched < s.episodes ? [{ label: "Mark all as watched", icon: <CheckCheck size={15} />, onSelect: () => void markReading({ show: s.key }, "read", showName(s), "Watched") }] : []),
      ...(s.watched + s.watching > 0 ? [{ label: "Mark all as not watched", icon: <Undo2 size={15} />, onSelect: () => void markReading({ show: s.key }, "unmarked", showName(s), "Not watched") }] : []),
    ];
  };
  return (
    <ContextMenu entriesFor={entries}>
      <div className="shows">
        {next.length > 0 && (
          <section aria-labelledby="next-up">
            <h2 id="next-up" className="shows__heading">
              Next up
            </h2>
            <ul className="next-up" role="list">
              {next.map((s) => (
                <li key={s.key}>
                  <button
                    type="button"
                    className="next-up__card"
                    title="Play in your video player"
                    onClick={() => openItem({ uid: s.next!.uid, title: s.next!.title ?? "", onlineOnly: false, readKind: null })}
                  >
                    <Cover title={s.name} seed={s.name} cover={{ uid: s.next!.uid, thumb: s.thumb ?? s.nextThumb, thumbLarge: null }} size="sm" />
                    <span className="next-up__text">
                      <Truncate className="next-up__show">{s.name}</Truncate>
                      <Truncate className="next-up__episode">{[s.next!.code, s.next!.title].filter(Boolean).join(" · ") || "Next episode"}</Truncate>
                    </span>
                    <Play size={15} className="next-up__play" aria-label="Play" />
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}
        <section aria-label="Shows">
          {next.length > 0 && <h2 className="shows__heading">All shows</h2>}
          <ul className="shows__grid" role="list">
            {list.map((s) => (
              <li key={s.key} data-show={s.key}>
                <button type="button" className="show-card" onClick={() => open(s)}>
                  <span className="grid-card__cover">
                    <Cover title={showName(s)} seed={showName(s)} cover={{ uid: s.coverUid, thumb: s.thumb, thumbLarge: null }} progress={s.watched && s.watched < s.episodes ? s.watched / s.episodes : null} />
                    {s.watched >= s.episodes && (
                      <span className="grid-card__marks">
                        <span className="read-mark read-mark--done">
                          <Check size={11} strokeWidth={3.5} />
                        </span>
                      </span>
                    )}
                  </span>
                  <span className="grid-card__text">
                    <Truncate className="grid-card__title">{showName(s)}</Truncate>
                    <Truncate className="grid-card__sub">{leftText(s)}</Truncate>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      </div>
    </ContextMenu>
  );
}
