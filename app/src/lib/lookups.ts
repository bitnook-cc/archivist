// Plain words for look-ups (tag providers): who is asked, and how a run went.
import type { Lookup, LookupResult } from "../api";
import { plural } from "./format";

/** "Your AI model" at the start of a sentence, "your AI model" inside one. */
export const inSentence = (name: string) => name.replace(/^Your /, "your ");

/** "Open Library", "Open Library and your AI model", "3 look-ups". */
export function whoIsAsked(ready: Pick<Lookup, "name">[]): string {
  if (ready.length === 1) return inSentence(ready[0].name);
  if (ready.length === 2) return `${inSentence(ready[0].name)} and ${inSentence(ready[1].name)}`;
  return `${ready.length} look-ups`;
}

/** "Ask Open Library about 34 items" / "… about this item". */
export function askLabel(ready: Pick<Lookup, "name">[], count: number, single = false): string {
  return `Ask ${whoIsAsked(ready)} about ${single ? "this item" : plural(count, "item")}`;
}

/** "Found suggestions for 21 of 34 items. 3 couldn’t be checked." (answers from earlier runs count too) */
export function resultText(r: LookupResult, cancelled = false): string {
  const parts: string[] = [];
  if (cancelled) parts.push("Stopped.");
  if (!r.items) parts.push("There was nothing to ask about.");
  else if (r.answered) parts.push(`Found suggestions for ${r.answered.toLocaleString()} of ${plural(r.items, "item")}.`);
  else parts.push(`Nothing found for ${r.items === 1 ? "this item" : `these ${plural(r.items, "item")}`}.`);
  if (r.failed) parts.push(`${r.failed.toLocaleString()} couldn’t be checked.`);
  return parts.join(" ");
}

export const STATUS_LABEL: Record<Lookup["status"], string> = {
  "not-allowed": "Not allowed on this computer",
  allowed: "Allowed",
  changed: "Changed since you allowed it",
  problem: "Problem",
};
