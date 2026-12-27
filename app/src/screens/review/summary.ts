import type { ItemProposal } from "../../api/types";
import { levelLabel, plural } from "../../lib/format";

/**
 * What the review summary says about a batch of suggestions. Counts rely on the core's flags
 * (`confident`, `missing`), never on the confidence alone: a place without its publisher is never
 * "right", whatever its score.
 */
export interface ReviewSummary {
  /** Complete and sure: what "Accept N" takes. */
  sure: ItemProposal[];
  /** Missing a required level ("need a publisher"). */
  incomplete: ItemProposal[];
  /** "Archivist sorted 17 items. 12 look right; 5 need a publisher." */
  title: string;
  /** The line under it. */
  text: string;
}

/** Items suggested for one show, series or author, to accept in one go. */
export interface ReviewGroup {
  key: string;
  /** "Black Books", "Image › Saga". */
  name: string;
  items: ItemProposal[];
}

/** Below this many a group is no quicker than its items. */
const GROUP_FROM = 2;

/**
 * The items by where they go, the largest group first: a show whatever the season, else the whole
 * place. What has no complete place or stands alone comes after them, as `single`.
 */
export function groupProposals(items: ItemProposal[]): { groups: ReviewGroup[]; single: ItemProposal[] } {
  const byPlace = new Map<string, ReviewGroup>();
  const single: ItemProposal[] = [];
  for (const p of items) {
    const place = p.suggestion.filter((n) => n.type !== "season");
    if (!place.length || p.missing) {
      single.push(p);
      continue;
    }
    const key = place.map((n) => n.id).join("/");
    const group = byPlace.get(key);
    if (group) group.items.push(p);
    else byPlace.set(key, { key, name: place.map((n) => n.name).join(" › "), items: [p] });
  }
  const groups = [...byPlace.values()].sort((a, b) => b.items.length - a.items.length || a.name.localeCompare(b.name));
  return {
    groups: groups.filter((g) => g.items.length >= GROUP_FROM),
    single: [...groups.filter((g) => g.items.length < GROUP_FROM).flatMap((g) => g.items), ...single],
  };
}

/** "5 need a publisher", "1 needs a category", or "5 need a place chosen" for several kinds. */
function needPhrase(incomplete: ItemProposal[]): string {
  const n = incomplete.length;
  const kinds = new Set(incomplete.map((p) => p.missing));
  const verb = n === 1 ? "needs" : "need";
  if (kinds.size === 1) {
    const [kind] = kinds;
    if (kind) {
      const word = levelLabel(kind).toLowerCase();
      return `${n.toLocaleString()} ${verb} ${/^[aeiou]/.test(word) ? "an" : "a"} ${word}`;
    }
  }
  return `${n.toLocaleString()} ${verb} a place chosen`;
}

/** `organize`: files can be moved (`LibraryInfo.organize`). */
export function reviewSummary(items: ItemProposal[], organize = true): ReviewSummary {
  const still = organize ? "Nothing is moved on disk until you organize." : "Your files stay where they are.";
  const sure = items.filter((p) => p.confident && !p.missing && p.suggestion.length > 0);
  const incomplete = items.filter((p) => !!p.missing);
  const sorted = `Archivist sorted ${plural(items.length, "item")}.`;
  const rest = items.length - sure.length;
  const unsure = rest - incomplete.length;
  const right = `${sure.length.toLocaleString()} ${sure.length === 1 ? "looks" : "look"} right`;
  let title: string;
  if (rest === 0) title = `${sorted} They all look right.`;
  else if (incomplete.length > 0) title = `${sorted} ${right}; ${needPhrase(incomplete)}.`;
  else title = `${sorted} ${right}.`;
  let text: string;
  if (rest === 0) text = `Accept them and they get their place in your library. ${still}`;
  else if (incomplete.length > 0 && unsure === 0)
    text = `Accept those in one go, then fill in the missing ${incomplete.length === 1 ? "part" : "parts"}. ${still}`;
  else text = `Accept those in one go, then look at the other ${rest.toLocaleString()} one by one. ${still}`;
  return { sure, incomplete, title, text };
}
