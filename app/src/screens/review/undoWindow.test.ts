import { afterEach, describe, expect, it, vi } from "vitest";
import { useToasts } from "../../ui";
import { afterUndoWindow, UNDO_WINDOW } from "./NewTags";

afterEach(() => vi.useRealTimers());

// F14: "Use X instead", the merge menu and "Not a real name" used to act at once, for good.
describe("merging or removing a new name", () => {
  it("waits for Undo, then happens", () => {
    vi.useFakeTimers();
    const run = vi.fn();
    const hide = vi.fn();
    afterUndoWindow({ title: "“Marvle” will be merged into Marvel", run, hide });
    expect(hide).toHaveBeenLastCalledWith(true);
    expect(run).not.toHaveBeenCalled();
    vi.advanceTimersByTime(UNDO_WINDOW);
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("changes nothing when undone", () => {
    vi.useFakeTimers();
    const run = vi.fn();
    const hide = vi.fn();
    afterUndoWindow({ title: "“Xyz” will be removed", run, hide });
    const toasts = useToasts.getState().toasts;
    const toast = toasts[toasts.length - 1];
    expect(toast.action?.label).toBe("Undo");
    toast.action!.onClick();
    expect(hide).toHaveBeenLastCalledWith(false);
    vi.advanceTimersByTime(UNDO_WINDOW * 2);
    expect(run).not.toHaveBeenCalled();
  });
});
