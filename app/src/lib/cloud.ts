// Plain-language texts for downloading online-only files and freeing up space.
import type { CloudPlan, CloudProgress } from "../api";
import { formatBytes, plural } from "./format";

const UNITS = ["B", "KB", "MB", "GB", "TB"];

/** "1.1 of 3.8 GB", or "860 MB of 3.8 GB" when the units differ. */
export function bytesOf(done: number, total: number): string {
  const a = formatBytes(done);
  const b = formatBytes(total);
  const unit = (s: string) => s.split(" ")[1];
  if (unit(a) === unit(b) && UNITS.includes(unit(a))) return `${a.split(" ")[0]} of ${b}`;
  return `${a} of ${b}`;
}

/** Details: "Download (240 MB)". */
export const downloadItemLabel = (bytes: number) => `Download (${formatBytes(bytes)})`;
/** Details: "Free up space (240 MB)". */
export const freeUpItemLabel = (bytes: number) => `Free up space (${formatBytes(bytes)})`;
/** The online-only notice: "Download all 42 files (3.8 GB)". */
export const downloadAllLabel = (files: number, bytes: number) =>
  files === 1 ? `Download it (${formatBytes(bytes)})` : `Download all ${plural(files, "file")} (${formatBytes(bytes)})`;
/** A selection: "Download 12 files (860 MB)". */
export const downloadSomeLabel = (files: number, bytes: number) => `Download ${plural(files, "file")} (${formatBytes(bytes)})`;
/** A selection: "Free up 2.1 GB". */
export const freeUpSomeLabel = (bytes: number) => `Free up ${formatBytes(bytes)}`;

/** Use the cloud app's own menu where Archivist can't free up space (Dropbox, OneDrive on a Mac). */
export const USE_FINDER = "Use “Remove Download” in Finder for files in Dropbox or OneDrive.";

/** "3.8 GB to download, 2.1 GB free on this drive", when the download takes much of the free space. */
export function spaceWarning(bytes: number, free: number | null): { text: string; tight: boolean } | null {
  if (free == null) return null;
  const text = `${formatBytes(bytes)} to download, ${formatBytes(free)} free on this drive`;
  if (bytes >= free) return { text: `${text}. There isn’t enough room for all of it.`, tight: true };
  // Large relative to what is left: more than half of the free space.
  if (bytes * 2 > free) return { text: `${text}.`, tight: false };
  return null;
}

export interface CloudConfirmText {
  title: string;
  body: string;
  /** Something to weigh first (little free space), or null. */
  warning: string | null;
  /** Shown under the body (files that can't be done from here), or null. */
  note: string | null;
  confirm: string;
}

/** The confirmation for a plan. `title`: the item's title when it is about one item. */
export function confirmText(plan: CloudPlan, title?: string): CloudConfirmText {
  const one = plan.files === 1;
  const them = one ? "it" : "them";
  const size = formatBytes(plan.bytes);
  const what = title && plan.items === 1 ? `“${title}”` : plural(plan.files, "file");
  if (plan.action === "download") {
    const space = spaceWarning(plan.bytes, plan.freeBytes);
    return {
      title: `Download ${what}?`,
      body: `${size} to download. Your cloud app brings ${them} to this computer and keeps ${them} here, so ${one ? "it opens" : "they open"} without the internet. Archivist then reads ${them} like any other file.`,
      warning: space?.text ?? null,
      note: plan.unsupported ? `${plural(plan.unsupported, "other file")} can’t be downloaded from here.` : null,
      confirm: `Download ${size}`,
    };
  }
  return {
    title: `Free up ${size}?`,
    body: `${title && plan.items === 1 ? `“${title}”` : one ? "The file" : `These ${plural(plan.files, "file")}`} will be online-only: ${one ? "it stays" : "they stay"} in your cloud and in your library, with ${one ? "its" : "their"} place, tags and reading progress. You can download ${them} again any time.`,
    warning: null,
    note: plan.useFinder ? USE_FINDER : plan.unsupported ? `${plural(plan.unsupported, "other file")} can’t be freed up from here.` : null,
    confirm: `Free up ${size}`,
  };
}

/** The second question when freeing up space for something that is being read. */
export function inUseText(plan: CloudPlan): { title: string; body: string; confirm: string } {
  const n = plan.inUseCount;
  const named = n === 1 && plan.inUse[0] ? `“${plan.inUse[0]}” is` : `${plural(n, "item")} are`;
  return {
    title: `${named} being read`,
    body: `${n === 1 ? "It" : "They"} will need to download again before you can read on. Your place in ${n === 1 ? "it" : "them"} is kept.`,
    confirm: "Free up anyway",
  };
}

/** The progress banner: "Downloading 12 of 42 files · 1.1 of 3.8 GB". */
export function progressText(p: CloudProgress): string {
  const n = Math.min(p.filesTotal, p.filesDone + (p.action === "download" && p.filesDone < p.filesTotal ? 1 : 0));
  if (p.action === "download") {
    const files = p.filesTotal === 1 ? "1 file" : `${n.toLocaleString()} of ${plural(p.filesTotal, "file")}`;
    return `Downloading ${files} · ${bytesOf(p.bytesDone, p.bytesTotal)}`;
  }
  // Everything is asked for at once; until the first file is done there is nothing to count.
  if (!p.filesDone) return `Freeing up space · waiting for your cloud app · ${plural(p.filesTotal, "file")}, ${formatBytes(p.bytesTotal)}`;
  return `Freeing up space · ${p.filesDone.toLocaleString()} of ${plural(p.filesTotal, "file")} · ${bytesOf(p.bytesDone, p.bytesTotal)}`;
}

/** How a request went, for a toast. */
export function resultText(p: CloudProgress): { tone: "success" | "info" | "error"; title: string; description?: string } {
  if (p.phase === "error") return { tone: "error", title: p.action === "download" ? "The download didn’t finish" : "Space couldn’t be freed up", description: p.error };
  const extra: string[] = [];
  if (p.notFinished)
    extra.push(
      p.action === "download"
        ? `${plural(p.notFinished, "file")} ${p.notFinished === 1 ? "is" : "are"} still on the way. Your cloud app will finish ${p.notFinished === 1 ? "it" : "them"}.`
        : `Your cloud app hasn’t freed up ${plural(p.notFinished, "file")} yet. It may still do it.`,
    );
  if (p.failed) extra.push(`${plural(p.failed, "file")} couldn’t be ${p.action === "download" ? "downloaded" : "freed up"}.`);
  const description = extra.length ? extra.join(" ") : undefined;
  const done = p.filesDone;
  if (p.phase === "cancelled")
    return {
      tone: "info",
      title: p.action === "download" ? "Download stopped" : "Stopped waiting",
      description:
        p.action === "download"
          ? done
            ? `${plural(done, "file")} ${done === 1 ? "was" : "were"} downloaded and ${done === 1 ? "stays" : "stay"} on this computer.`
            : "Nothing was downloaded."
          : "What was asked for may still be freed up by your cloud app.",
    };
  if (p.action === "download") return { tone: done ? "success" : "info", title: done ? `Downloaded ${plural(done, "file")}` : "Nothing was downloaded", description };
  return { tone: done ? "success" : "info", title: done ? `Freed up ${formatBytes(p.bytesDone)}` : "Nothing was freed up yet", description };
}
