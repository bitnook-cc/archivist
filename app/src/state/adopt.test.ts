import { describe, expect, it, vi } from "vitest";
import { setBackend, type Backend } from "../api";
import { adoptingIfNeeded, isNotAdopted, useAdopt } from "./adopt";

const QUESTION = "This organize was started on STUDIO-PC. Finish it here?";

/** A run that is refused until the journal was adopted. */
function backend() {
  let adopted = false;
  const b = { journalAdopt: vi.fn(async () => void (adopted = true)) };
  setBackend(b as unknown as Backend);
  const call = vi.fn(async () => {
    if (!adopted) throw QUESTION;
    return "finished";
  });
  return { b, call };
}

async function answer(yes: boolean) {
  await vi.waitFor(() => expect(useAdopt.getState().ask).not.toBeNull());
  expect(useAdopt.getState().ask!.question).toBe(QUESTION);
  useAdopt.getState().ask!.answer(yes);
}

describe("finishing a run another computer started", () => {
  it("asks, takes it over on yes and tries again", async () => {
    const { b, call } = backend();
    const done = adoptingIfNeeded("j1", call);
    await answer(true);
    expect(await done).toBe("finished");
    expect(b.journalAdopt).toHaveBeenCalledWith("j1");
    expect(call).toHaveBeenCalledTimes(2);
    expect(useAdopt.getState().ask).toBeNull();
  });

  it("does nothing on no, quietly", async () => {
    const { b, call } = backend();
    const done = adoptingIfNeeded("j1", call);
    await answer(false);
    await expect(done).rejects.toSatisfy(isNotAdopted);
    expect(b.journalAdopt).not.toHaveBeenCalled();
  });

  it("passes other errors through without asking", async () => {
    backend();
    await expect(adoptingIfNeeded("j1", async () => Promise.reject(new Error("disk full")))).rejects.toThrow("disk full");
    expect(useAdopt.getState().ask).toBeNull();
  });
});
