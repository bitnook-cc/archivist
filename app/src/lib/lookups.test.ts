import { describe, expect, it } from "vitest";
import type { Lookup } from "../api";
import { askLabel, listNames, modelsNote, nextStep, resultText, setupHint, skippedText, waitingForSetup, whoIsAsked } from "./lookups";

const r = { items: 34, answered: 21, touched: 21, failed: 3, reused: 0, asked: 34, covers: 0, askedLookups: [], notAllowed: [], missingCredential: [], failures: [] };

describe("look-up copy", () => {
  it("says what a model is asked about", () => {
    const ai = { name: "Your AI model", kind: "llm" as const, local: true };
    const dbs = [{ name: "Metron", kind: "metron" as const, local: false }, { name: "ComicVine", kind: "comicvine" as const, local: false }];
    expect(modelsNote(dbs, "comics")).toBeNull();
    expect(modelsNote([...dbs, ai], "comics")).toBe("Your AI model is only asked about what Metron and ComicVine don’t know.");
    // Open Library doesn't know which game a book belongs to.
    const books = { name: "Open Library", kind: "openlibrary" as const, local: false };
    expect(modelsNote([books, { ...ai, local: false }], "ttrpg")).toBe("Your AI model is only asked about items Archivist isn’t sure about. That may be charged to your account.");
  });

  it("names who is asked", () => {
    expect(whoIsAsked([{ name: "Open Library" }])).toBe("Open Library");
    expect(whoIsAsked([{ name: "Open Library" }, { name: "Your AI model" }])).toBe("Open Library and your AI model");
    expect(whoIsAsked([{ name: "a" }, { name: "b" }, { name: "c" }])).toBe("3 look-ups");
    expect(askLabel([{ name: "Open Library" }], 34)).toBe("Ask Open Library about 34 items");
    expect(askLabel([{ name: "Your AI model" }], 1, true)).toBe("Ask your AI model about this item");
  });
  it("says how a run went", () => {
    expect(resultText(r)).toBe("Found suggestions for 21 of 34 items. 3 couldn’t be checked.");
    // A repeat run: the answers come from earlier runs and change nothing, but still count.
    expect(resultText({ ...r, touched: 0, failed: 0, reused: 21 })).toBe("Found suggestions for 21 of 34 items.");
    expect(resultText({ ...r, answered: 0, touched: 0, failed: 0 })).toBe("Nothing found for these 34 items.");
    expect(resultText({ ...r, items: 0, answered: 0, touched: 0, failed: 0 }, true)).toBe("Stopped. There was nothing to ask about.");
    // Open Library found covers for books without one of their own.
    expect(resultText({ ...r, failed: 0, covers: 2 })).toBe("Found suggestions for 21 of 34 items. Found 2 covers online for items without one.");
    expect(resultText({ ...r, failed: 0, covers: 1 })).toBe("Found suggestions for 21 of 34 items. Found a cover online for an item without one.");
  });
});

const metron: Pick<Lookup, "name" | "status" | "problem" | "enabled" | "credential" | "credentialRequired" | "hasCredential"> = {
  name: "Metron",
  status: "not-allowed",
  problem: null,
  enabled: true,
  credential: "login",
  credentialRequired: true,
  hasCredential: false,
};

describe("the next step for a look-up", () => {
  it("asks for the login or key first, then permission", () => {
    expect(nextStep(metron)).toEqual({ kind: "credential", label: "Needs your Metron login", tone: "warning", action: "Add login…" });
    // Allowed already, but without its login it still can't run.
    expect(nextStep({ ...metron, status: "allowed" }).kind).toBe("credential");
    const cv = { ...metron, name: "ComicVine", credential: "api-key" as const };
    expect(nextStep(cv)).toMatchObject({ label: "Needs your ComicVine API key", action: "Add API key…" });
    expect(nextStep({ ...metron, hasCredential: true })).toMatchObject({ kind: "allow", label: "Not allowed on this computer", action: "Allow on this computer…" });
    expect(nextStep({ ...metron, hasCredential: true, status: "changed" })).toMatchObject({ kind: "allow-again", label: "Changed since you allowed it" });
    expect(nextStep({ ...metron, hasCredential: true, status: "allowed" })).toMatchObject({ kind: "ready", label: "Allowed", action: null });
    expect(nextStep({ ...metron, hasCredential: true, status: "allowed", enabled: false }).kind).toBe("allow");
  });
  it("puts a broken definition first and doesn't ask for optional keys", () => {
    expect(nextStep({ ...metron, status: "problem", problem: "bad" })).toMatchObject({ kind: "problem", action: null });
    const ai = { ...metron, name: "Your AI model", credential: "api-key" as const, credentialRequired: false, status: "allowed" as const };
    expect(nextStep(ai).kind).toBe("ready");
    expect(waitingForSetup([metron, ai, { ...metron, status: "problem" as const }])).toEqual([metron]);
  });
  it("words the hint and skipped look-ups", () => {
    expect(listNames(["Metron"])).toBe("Metron");
    expect(listNames(["Open Library", "Metron", "ComicVine"])).toBe("Open Library, Metron and ComicVine");
    expect(setupHint(["Metron", "ComicVine"])).toBe("This library suggests 2 look-ups: Metron and ComicVine. Set them up in Settings.");
    expect(setupHint(["Metron"])).toBe("This library suggests a look-up: Metron. Set it up in Settings.");
    expect(skippedText({ id: "metron", lookup: "Metron", credential: "login" })).toBe("Metron was skipped — add your login in Settings › Look-ups");
    expect(skippedText({ id: "comicvine", lookup: "ComicVine", credential: "api-key" })).toBe("ComicVine was skipped — add your API key in Settings › Look-ups");
  });
});
