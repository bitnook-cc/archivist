// A show's episodes come season by season, each under a heading with how many were watched.
import { CheckCheck, Undo2 } from "lucide-react";
import type { ReactNode } from "react";
import type { ItemSummary, Season, Show } from "../../api";
import { factsOf } from "../../lib/format";
import { markReading } from "../../state/reader";
import { Button } from "../../ui";

/** Rows under one heading: `start` is the index of the first one. */
export interface Group {
  key: string;
  start: number;
  head: ReactNode;
}

/** "All watched", "2 of 5 watched". */
export const watchedText = (s: Pick<Season, "episodes" | "watched">) =>
  s.watched >= s.episodes ? "All watched" : s.watched ? `${s.watched} of ${s.episodes} watched` : `${s.episodes} ${s.episodes === 1 ? "episode" : "episodes"}`;

export function SeasonHead({ show, season }: { show: Pick<Show, "key" | "name">; season: Season }) {
  const all = season.watched >= season.episodes;
  const label = season.name || "Episodes";
  const what = [show.name, season.name].filter(Boolean).join(", ") || label;
  return (
    <div className="season-head">
      <h2>{label}</h2>
      <span className="season-head__count">{watchedText(season)}</span>
      <Button
        size="sm"
        variant="ghost"
        icon={all ? <Undo2 size={14} /> : <CheckCheck size={14} />}
        onClick={() => void markReading({ show: show.key, season: season.name }, all ? "unmarked" : "read", what, all ? "Not watched" : "Watched")}
      >
        {all ? "Mark as not watched" : "Mark season as watched"}
      </Button>
    </div>
  );
}

/** The seasons of a show's listed episodes. */
export function seasonGroups(items: ItemSummary[], show: Pick<Show, "key" | "name"> & { seasons?: Season[] }): Group[] {
  const out: Group[] = [];
  const nameOf = (it: ItemSummary) => factsOf(it).season ?? "";
  items.forEach((it, i) => {
    const name = nameOf(it);
    if (out.length && out[out.length - 1].key === name) return;
    const listed = items.filter((x) => nameOf(x) === name);
    // The show's own count, also while the list is filtered.
    const season = show.seasons?.find((s) => s.name === name) ?? { name, episodes: listed.length, watched: listed.filter((x) => x.reading === "read").length };
    out.push({ key: name, start: i, head: <SeasonHead show={show} season={season} /> });
  });
  return out;
}
