// Downloads and "free up space" (`cloud://progress`): the running request, the confirmation the
// user is being asked, and one listener for the whole app (synced with `cloud_status` when a
// library opens).
import { useEffect } from "react";
import { create } from "zustand";
import { api, type CloudAction, type CloudProgress, type CloudScope } from "../api";
import { invalidateLibrary } from "../api/queries";
import { isCurrent } from "../api/session";
import { resultText } from "../lib/cloud";
import { toast } from "../ui/Toast";
import { useUI } from "./store";

/** A request waiting for the user's OK (the confirmation dialog shows it). */
export interface CloudAsk {
  action: CloudAction;
  scope: CloudScope;
  /** The item's title, when it is about one item. */
  title?: string;
}

interface CloudState {
  /** The running request, or null. */
  progress: CloudProgress | null;
  ask: CloudAsk | null;
  setProgress: (p: CloudProgress | null) => void;
  setAsk: (a: CloudAsk | null) => void;
}

export const useCloud = create<CloudState>((set) => ({
  progress: null,
  ask: null,
  setProgress: (progress) => set({ progress }),
  setAsk: (ask) => set({ ask }),
}));

/** Ask the user to confirm downloading (or freeing up) the files of `scope`. */
export const askCloud = (action: CloudAction, scope: CloudScope, title?: string) => useCloud.getState().setAsk({ action, scope, title });

/**
 * How far item `uid`'s download is (0..1) while a download runs and the item is part of it, else null
 * (the cloud badge then shows a progress ring).
 */
export function useDownloadFraction(uid: string | undefined): number | null {
  return useCloud((s) => {
    const p = s.progress;
    if (!uid || !p || p.action !== "download") return null;
    if (p.current?.uid === uid) return p.current.fraction;
    return p.waiting.includes(uid) ? 0 : null;
  });
}

/** Whether item `uid` is part of the running request. */
export const useInCloudRequest = (uid: string | undefined) => useCloud((s) => !!uid && !!s.progress?.waiting.includes(uid));

let terminalSeen = 0;

export function handleCloudEvent(p: CloudProgress) {
  // Not for a library that was closed or replaced (S13, F4).
  if (!useUI.getState().library || !isCurrent(p)) return;
  const s = useCloud.getState();
  if (p.phase === "running") {
    s.setProgress(p);
    return;
  }
  terminalSeen++;
  s.setProgress(null);
  void invalidateLibrary();
  const r = resultText(p);
  toast({ tone: r.tone, title: r.title, description: r.description, duration: r.tone === "error" ? 0 : undefined });
}

/** Mount once, at the root. */
export function useCloudEvents() {
  const root = useUI((s) => s.library?.root);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    api
      .onCloudProgress((p) => handleCloudEvent(p))
      .then((u) => (cancelled ? u() : (unlisten = u)))
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    useCloud.getState().setProgress(null);
    useCloud.getState().setAsk(null);
    if (!root) return;
    const seen = terminalSeen;
    api
      .cloudStatus()
      .then((p) => {
        if (useUI.getState().library?.root !== root || terminalSeen !== seen) return;
        if (p) useCloud.getState().setProgress(p);
      })
      .catch(() => undefined);
  }, [root]);
}
