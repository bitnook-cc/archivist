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
  /** "We sorted 17 items. 12 look right; 5 need a publisher." */
  title: string;
  /** The line under it. */
  text: string;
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

export function reviewSummary(items: ItemProposal[]): ReviewSummary {
  const sure = items.filter((p) => p.confident && !p.missing && p.suggestion.length > 0);
  const incomplete = items.filter((p) => !!p.missing);
  const sorted = `We sorted ${plural(items.length, "item")}.`;
  const rest = items.length - sure.length;
  const unsure = rest - incomplete.length;
  const right = `${sure.length.toLocaleString()} ${sure.length === 1 ? "looks" : "look"} right`;
  let title: string;
  if (rest === 0) title = `${sorted} They all look right.`;
  else if (incomplete.length > 0) title = `${sorted} ${right}; ${needPhrase(incomplete)}.`;
  else title = `${sorted} ${right}.`;
  let text: string;
  if (rest === 0) text = "Accept them and they get their place in your library. Nothing is moved on disk until you organize.";
  else if (incomplete.length > 0 && unsure === 0)
    text = `Accept those in one go, then we’ll fill in the missing ${incomplete.length === 1 ? "part" : "parts"} together. Nothing is moved on disk until you organize.`;
  else text = `Accept those in one go, then we’ll look at the other ${rest.toLocaleString()} together. Nothing is moved on disk until you organize.`;
  return { sure, incomplete, title, text };
}
