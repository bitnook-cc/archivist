import type { FilingResult } from "../../api";

/** Where an organize, undo, finish or put-back left the files: read from the journal, never from the button pressed (F11). */
export type Outcome = "organized" | "undone" | "stopped";

export function outcomeOf(r: FilingResult): Outcome {
  if (r.cancelled || r.entry.status === "interrupted") return "stopped";
  return r.entry.status === "undone" ? "undone" : "organized";
}
