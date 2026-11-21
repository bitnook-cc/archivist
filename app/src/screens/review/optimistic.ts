import { useCallback, useState } from "react";

/**
 * Hide items right away while a change is saved, and bring each one back if *its own*
 * call fails (F2). Every call gets its own promise, so overlapping calls (Enter pressed
 * three times quickly) never lose a rollback.
 */
export function useOptimisticHide() {
  const [hidden, setHidden] = useState<Set<number>>(() => new Set());

  const run = useCallback(async <T,>(ids: number[], call: () => Promise<T>, onError: (e: unknown) => void): Promise<T | undefined> => {
    setHidden((s) => new Set([...s, ...ids]));
    try {
      return await call();
    } catch (e) {
      setHidden((s) => {
        const n = new Set(s);
        ids.forEach((i) => n.delete(i));
        return n;
      });
      onError(e);
      return undefined;
    }
  }, []);

  /** Show items again (their change was undone). */
  const unhide = useCallback((ids: number[]) => {
    setHidden((s) => {
      const n = new Set(s);
      ids.forEach((i) => n.delete(i));
      return n;
    });
  }, []);

  return { hidden, run, unhide };
}
