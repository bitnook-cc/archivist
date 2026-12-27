// Opening an item: in the reader, in the user's video player, or in another app. One place, so
// that Enter, Details, Quick Look and the right-click menu do and say the same.
import { BookOpen, ExternalLink, Play } from "lucide-react";
import type { ReactNode } from "react";
import { api, type ItemSummary } from "../../api";
import { hasReading, isVideo } from "../../lib/format";
import { canRead, useReader } from "../../state/reader";
import { toast } from "../../ui";

export interface OpenAction {
  label: string;
  icon: ReactNode;
  /** What to do first for a file that is only in the cloud. */
  offline: string;
  hint?: string;
}

/** What opening `item` does, in words. */
export function openAction(item: Pick<ItemSummary, "readKind" | "formats" | "reading" | "progress">, size = 15): OpenAction {
  if (canRead(item)) {
    const started = item.reading === "reading" && (item.progress ?? 0) > 0;
    return { label: started ? "Continue reading" : "Read", icon: <BookOpen size={size} />, offline: "Download it to read it." };
  }
  if (isVideo(item)) return { label: "Play", icon: <Play size={size} />, offline: "Download it to play it.", hint: "Opens in your video player" };
  return { label: "Open", icon: <ExternalLink size={size} />, offline: "Download it to open it.", hint: hasReading(item) ? "Opens in your reading app" : "Opens in another app" };
}

/** Open an item: books, comics, PDFs and pictures in the reader, anything else in its own app. */
export function openItem(item: Pick<ItemSummary, "uid" | "title" | "onlineOnly" | "readKind">) {
  if (canRead(item)) useReader.getState().open(item);
  else void openElsewhere(item.uid);
}

async function openElsewhere(uid: string) {
  try {
    const item = await api.itemGet(uid);
    const file = item.files.find((f) => f.preferred) ?? item.files[0];
    if (file) await api.openPath(file.path);
  } catch (e) {
    toast({ tone: "error", title: "Couldn't open the file", description: String(e) });
  }
}
