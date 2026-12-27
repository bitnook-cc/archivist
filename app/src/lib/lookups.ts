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
  if (r.covers) parts.push(r.covers === 1 ? "Found a cover online for an item without one." : `Found ${r.covers.toLocaleString()} covers online for items without one.`);
  if (r.failed) parts.push(`${r.failed.toLocaleString()} couldn’t be checked.`);
  return parts.join(" ");
}

/** "Metron", "Metron and ComicVine", "Open Library, Metron and ComicVine". */
export function listNames(names: string[]): string {
  if (names.length <= 1) return names[0] ?? "";
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

/** The services that know what a library of this kind holds (nobody does for game books). */
const KNOWS: Partial<Record<Lookup["kind"], string[]>> = {
  tmdb: ["movies", "tv"],
  metron: ["comics"],
  comicvine: ["comics"],
  openlibrary: ["books"],
};

/** Models are asked last: "Your AI model is only asked about what TMDB doesn’t know. That may be charged to your account." */
export function modelsNote(ready: Pick<Lookup, "name" | "kind" | "local">[], libraryKind: string | undefined): string | null {
  const models = ready.filter((l) => l.kind === "llm");
  if (!models.length) return null;
  const services = ready.filter((l) => KNOWS[l.kind]?.includes(libraryKind ?? ""));
  const about = services.length ? `what ${listNames(services.map((l) => l.name))} ${services.length > 1 ? "don’t" : "doesn’t"} know` : "items Archivist isn’t sure about";
  const paid = models.some((l) => !l.local);
  return `${listNames(models.map((l) => l.name))} ${models.length > 1 ? "are" : "is"} only asked about ${about}.${paid ? " That may be charged to your account." : ""}`;
}

/** "login" / "API key": what a look-up needs from the keychain, in words. */
export const credentialNoun = (c: Lookup["credential"]) => (c === "login" ? "login" : "API key");

type StepLookup = Pick<Lookup, "name" | "status" | "problem" | "enabled" | "credential" | "credentialRequired" | "hasCredential">;

/** What a look-up's row asks the user to do next, in the order it has to happen. */
export interface NextStep {
  /** credential: add a login or key; allow / allow-again: the allow dialog; ready: nothing to do; problem: fix library.toml. */
  kind: "problem" | "credential" | "allow" | "allow-again" | "ready";
  /** The status badge: "Needs your Metron login", "Not allowed on this computer", "Allowed". */
  label: string;
  tone: "neutral" | "success" | "warning" | "danger";
  /** The one primary button for that step, if any. */
  action: string | null;
}

/**
 * The next step for a look-up: a broken definition first (nothing else helps), then a missing
 * login or key, then permission on this computer, then it's ready.
 */
export function nextStep(l: StepLookup): NextStep {
  if (l.status === "problem") return { kind: "problem", label: "Problem", tone: "danger", action: null };
  if (l.credentialRequired && !l.hasCredential) {
    const noun = credentialNoun(l.credential);
    return { kind: "credential", label: `Needs your ${l.name} ${noun}`, tone: "warning", action: l.credential === "login" ? "Add login…" : "Add API key…" };
  }
  if (l.status === "not-allowed") return { kind: "allow", label: "Not allowed on this computer", tone: "neutral", action: "Allow on this computer…" };
  if (l.status === "changed") return { kind: "allow-again", label: "Changed since you allowed it", tone: "warning", action: "Check and allow again…" };
  if (!l.enabled) return { kind: "allow", label: "Turned off in this library", tone: "neutral", action: "Turn on…" };
  return { kind: "ready", label: "Allowed", tone: "success", action: null };
}

/** Look-ups that still need something from the user before they can run (a broken one can't be fixed here). */
export const waitingForSetup = <T extends StepLookup>(list: T[]) => list.filter((l) => !["ready", "problem"].includes(nextStep(l).kind));

/** "This library suggests 2 look-ups: Metron and ComicVine. Set them up in Settings." */
export function setupHint(names: string[]): string {
  if (names.length === 1) return `This library suggests a look-up: ${names[0]}. Set it up in Settings.`;
  return `This library suggests ${names.length} look-ups: ${listNames(names)}. Set them up in Settings.`;
}

/** "Metron was skipped — add your login in Settings › Look-ups". */
export const skippedText = (s: LookupResult["missingCredential"][number]) => `${s.lookup} was skipped — add your ${credentialNoun(s.credential)} in Settings › Look-ups`;
