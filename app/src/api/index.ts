import type { Backend } from "./backend";
import { mockBackend } from "./mock";
import { tauriBackend } from "./tauri";

export * from "./types";
export type { Backend, MenuId, Unlisten } from "./backend";

/** True when running inside the Tauri webview. */
export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** The active backend: real Tauri commands in the app, in-memory mock in a plain browser. */
export const api: Backend = isTauri ? tauriBackend : mockBackend;
