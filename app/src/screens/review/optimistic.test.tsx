import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { teachOffers } from "./HierarchyPicker";
import { useOptimisticHide } from "./optimistic";

function later<T>(ms: number, value: T, fail = false) {
  return new Promise<T>((resolve, reject) => setTimeout(() => (fail ? reject(new Error("busy")) : resolve(value)), ms));
}

describe("optimistic accept (F2)", () => {
  it("rolls back exactly the call that failed when calls overlap", async () => {
    const { result } = renderHook(() => useOptimisticHide());
    const onError = vi.fn();
    let all: Promise<unknown>[] = [];
    act(() => {
      // Enter pressed three times quickly; the first save fails last.
      all = [
        result.current.run([1], () => later(30, 1, true), onError),
        result.current.run([2], () => later(5, 1), onError),
        result.current.run([3], () => later(10, 1), onError),
      ];
    });
    expect([...result.current.hidden].sort()).toEqual([1, 2, 3]);
    await act(async () => {
      await Promise.all(all);
    });
    expect([...result.current.hidden].sort()).toEqual([2, 3]);
    expect(onError).toHaveBeenCalledTimes(1);
    expect(String(onError.mock.calls[0][0])).toContain("busy");
  });

  it("returns the result of a successful call", async () => {
    const { result } = renderHook(() => useOptimisticHide());
    let value: unknown;
    await act(async () => {
      value = await result.current.run([7], () => later(1, 42), () => undefined);
    });
    expect(value).toBe(42);
    expect(result.current.hidden.has(7)).toBe(true);
  });
});

describe("Always file … under … (C6)", () => {
  const levels = ["publisher", "series"];
  it("offers a value only where the chosen place differs", () => {
    const candidates = [{ level: "series", value: "Marvel Masterworks" }];
    expect(teachOffers(candidates, ["Marvel", "X-Men"], levels)).toEqual([{ value: "Marvel Masterworks", under: "X-Men" }]);
    expect(teachOffers(candidates, ["Marvel", "marvel masterworks"], levels)).toEqual([]);
    expect(teachOffers([{ level: "publisher", value: "Marvel Comics" }], ["Marvel", "X-Men"], levels)).toEqual([{ value: "Marvel Comics", under: "Marvel" }]);
    expect(teachOffers([{ level: "genre", value: "Horror" }], ["Marvel", "X-Men"], levels)).toEqual([]);
  });
});
