import type { Backend } from "./backend";
import { tauriBackend } from "./tauri";

export * from "./types";
export type { Backend, MenuId, Unlisten } from "./backend";
export type { EpubEntry, EpubLoader } from "./epub";

/** True when running inside the Tauri webview. */
export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/**
 * The message the core's "an organize was interrupted" refusal arrives as (scans, assignments,
 * new plans and undos wait until that run is finished or put back).
 */
export const INTERRUPTED = "An earlier organize was interrupted.";

/** Whether an error is the interrupted-organize refusal. */
export const isInterrupted = (e: unknown) => String(e).includes(INTERRUPTED);

const interruptedListeners = new Set<() => void>();

/** Called whenever a command is refused because an organize was interrupted (the UI then offers to finish it or put it back). */
export function onInterrupted(cb: () => void): () => void {
  interruptedListeners.add(cb);
  return () => interruptedListeners.delete(cb);
}

/** Tell the listeners when `e` is the interrupted-organize refusal. */
export function reportIfInterrupted(e: unknown) {
  if (isInterrupted(e)) for (const cb of interruptedListeners) cb();
}

/** `b` with every failed command checked for the interrupted-organize refusal. */
function watched(b: Backend): Backend {
  return new Proxy(b, {
    get(target, prop, receiver) {
      const value = Reflect.get(target, prop, receiver);
      if (typeof value !== "function") return value;
      return (...args: unknown[]) => {
        const out = value.apply(target, args);
        return out instanceof Promise
          ? out.catch((e: unknown) => {
              reportIfInterrupted(e);
              throw e;
            })
          : out;
      };
    },
  });
}

/**
 * The active backend: real Tauri commands in the app. In a dev build running in a plain browser,
 * `loadBackend()` swaps in the in-memory mock (it is not part of production bundles).
 */
export let api: Backend = watched(tauriBackend);

/** Call once before rendering. */
export async function loadBackend(): Promise<void> {
  if (!isTauri && import.meta.env.DEV) {
    const { mockBackend } = await import("./mock");
    api = watched(mockBackend);
  }
}

/** Tests: use another backend. */
export function setBackend(b: Backend) {
  api = watched(b);
}
