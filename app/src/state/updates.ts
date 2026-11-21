// App updates: a quiet check at most once a day; a found update downloads in the background and
// is then offered as "Restart to update". Never blocks anything, never asks twice.
import { useEffect } from "react";
import { create } from "zustand";
import { api } from "../api";
import { ORGANIZING_HINT, useUI } from "./store";

const DAY = 24 * 60 * 60 * 1000;
const KEY = "archivist.updateCheckedAt";
/** Give the app a moment to settle before the first check. */
const FIRST_CHECK_AFTER = 8_000;

export type UpdateStatus = "idle" | "checking" | "up-to-date" | "downloading" | "ready" | "failed";

interface UpdateState {
  status: UpdateStatus;
  version: string | null;
  /** The last manual check failed with this message. */
  error: string | null;
  /** Look for an update. `manual`: the user asked (Settings), so say how it went. */
  check: (manual?: boolean) => Promise<void>;
  restart: () => Promise<void>;
}

const lastChecked = () => {
  try {
    return Number(localStorage.getItem(KEY)) || 0;
  } catch {
    return 0;
  }
};
const markChecked = () => {
  try {
    localStorage.setItem(KEY, String(Date.now()));
  } catch {
    /* ignore */
  }
};

export const useUpdate = create<UpdateState>((set, get) => ({
  status: "idle",
  version: null,
  error: null,
  async check(manual = false) {
    const { status } = get();
    if (status === "checking" || status === "downloading" || status === "ready") return;
    set({ status: "checking", error: null });
    try {
      const found = await api.updateCheck();
      markChecked();
      if (!found) {
        set({ status: "up-to-date" });
        return;
      }
      set({ status: "downloading", version: found.version });
      await api.updateDownload();
      set({ status: "ready" });
    } catch (e) {
      // A quiet check that fails (offline, GitHub down) just tries again tomorrow.
      set({ status: manual ? "failed" : "idle", error: manual ? String(e) : null });
    }
  },
  async restart() {
    if (useUI.getState().sheetLocked) throw new Error(ORGANIZING_HINT);
    await api.updateRestart();
  },
}));

/** The daily quiet check. Mount once, at the root. */
export function useUpdates() {
  useEffect(() => {
    if (Date.now() - lastChecked() < DAY) return;
    const t = setTimeout(() => void useUpdate.getState().check(), FIRST_CHECK_AFTER);
    return () => clearTimeout(t);
  }, []);
}
