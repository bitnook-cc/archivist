import { describe, expect, it, vi } from "vitest";
import { api, isInterrupted, onInterrupted, setBackend, type Backend } from "./index";

const REFUSAL = "An earlier organize was interrupted. Finish it or put everything back first (you'll find it in History).";

describe("interrupted-organize refusals", () => {
  it("reach the listeners, and the error still reaches the caller", async () => {
    const fake = {
      scanStart: () => Promise.reject(REFUSAL),
      scanCancel: () => Promise.reject("Something else went wrong."),
    } as unknown as Backend;
    setBackend(fake);
    const seen = vi.fn();
    const stop = onInterrupted(seen);
    await expect(api.scanStart()).rejects.toBe(REFUSAL);
    expect(seen).toHaveBeenCalledTimes(1);
    await expect(api.scanCancel()).rejects.toBe("Something else went wrong.");
    expect(seen).toHaveBeenCalledTimes(1);
    stop();
    await expect(api.scanStart()).rejects.toBe(REFUSAL);
    expect(seen).toHaveBeenCalledTimes(1);
    expect(isInterrupted(new Error(REFUSAL))).toBe(true);
  });
});
