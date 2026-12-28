// Covers arriving during a scan or a look-up: items swap them in, the list of shows follows now and then.
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, type LibraryInfo, type ThumbReady } from "../api";
import { queryClient } from "../api/queries";
import { useCovers, useThumbEvents } from "./covers";
import { useUI } from "./store";

let ready: (items: ThumbReady[]) => void;

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(api, "onThumbsReady").mockImplementation(async (cb) => {
    ready = cb;
    return () => undefined;
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  useUI.setState({ library: null });
});

it("shows are asked for again while covers keep coming in, but not for each one", async () => {
  useUI.setState({ library: { root: "/tv", kind: "tv" } as LibraryInfo });
  const again = vi.spyOn(queryClient, "invalidateQueries").mockResolvedValue();
  renderHook(() => useThumbEvents());
  await act(async () => undefined);
  // A cover every 250 ms for 4 s: never a pause.
  for (let i = 0; i < 16; i++) {
    act(() => ready([{ uid: `itm_${i}`, thumb: `t${i}`, thumbLarge: null }]));
    act(() => void vi.advanceTimersByTime(250));
  }
  expect(Object.keys(useCovers.getState().byUid)).toHaveLength(16);
  expect(again).toHaveBeenCalledTimes(2);
  act(() => void vi.advanceTimersByTime(2000));
  expect(again).toHaveBeenCalledTimes(3);
});
