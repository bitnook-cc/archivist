import { describe, expect, it } from "vitest";
import type { FilingResult, HistoryEntry } from "../../api";
import { outcomeOf } from "./outcome";
import { pendingText } from "./PendingPrompt";

const entry = (status: HistoryEntry["status"], interrupted: HistoryEntry["interrupted"] = null): HistoryEntry => ({
  id: "j1",
  appliedAt: "2026-11-22T10:00:00Z",
  moves: 3,
  failed: 0,
  items: 3,
  status,
  interrupted,
  catalogOnly: false,
  summary: "",
});
const result = (e: HistoryEntry, cancelled = false): FilingResult => ({ entry: e, moved: 1, restored: 1, failed: [], cancelled });

// F11: after a stopped Undo, "Put everything back" (rollback) re-applies the moves and
// "Finish" (resume) finishes putting files back. The sheet must say so and show what the
// journal ended in, not what the button was called.
describe("a stopped run's recovery", () => {
  it("names the buttons by what they do to the files", () => {
    const undo = pendingText(entry("interrupted", "undo"));
    expect(undo.resume).toBe("Finish putting back");
    expect(undo.rollback).toBe("Keep them organized");
    const organize = pendingText(entry("interrupted", "organize"));
    expect(organize.resume).toBe("Finish organizing");
    expect(organize.rollback).toBe("Put everything back");
  });

  it("ends where the journal says", () => {
    // Rolling back a stopped undo leaves the files organized.
    expect(outcomeOf(result(entry("applied")))).toBe("organized");
    expect(outcomeOf(result(entry("partial")))).toBe("organized");
    // Resuming a stopped undo puts them back.
    expect(outcomeOf(result(entry("undone")))).toBe("undone");
    expect(outcomeOf(result(entry("interrupted", "undo")))).toBe("stopped");
    expect(outcomeOf(result(entry("applied"), true))).toBe("stopped");
  });
});
