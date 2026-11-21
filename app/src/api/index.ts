import type { Backend } from "./backend";
import { tauriBackend } from "./tauri";

export * from "./types";
export type { Backend, MenuId, Unlisten } from "./backend";

/** True when running inside the Tauri webview. */
export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/**
 * The active backend: real Tauri commands in the app. In a dev build running in a plain browser,
 * `loadBackend()` swaps in the in-memory mock (it is not part of production bundles).
 */
export let api: Backend = tauriBackend;

/** Call once before rendering. */
export async function loadBackend(): Promise<void> {
  if (!isTauri && import.meta.env.DEV) {
    const { mockBackend } = await import("./mock");
    api = mockBackend;
  }
}

/** Tests: use another backend. */
export function setBackend(b: Backend) {
  api = b;
}
