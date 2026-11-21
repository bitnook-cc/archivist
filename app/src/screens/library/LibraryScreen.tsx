import { useEffect, useRef, useState } from "react";
import { useUI } from "../../state/store";
import { SplitView } from "../../ui";
import { HistoryScreen } from "../history/HistoryScreen";
import { OrganizeSheet } from "../organize/OrganizeSheet";
import { ReviewScreen } from "../review/ReviewScreen";
import { SettingsSheet } from "../settings/SettingsSheet";
import { BrowseView } from "./BrowseView";
import { Inspector } from "./Inspector";
import { LibrarySidebar } from "./LibrarySidebar";
import { QuickPreview } from "./QuickPreview";
import { PendingPrompt } from "../organize/PendingPrompt";
import { isForControl } from "../../lib/keys";
import "./library.css";

function isTyping(el: EventTarget | null) {
  const t = el as HTMLElement | null;
  return !!t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable);
}

/** Below this width the inspector floats over the content instead of taking a column. */
function useNarrow() {
  const q = "(max-width: 1099px)";
  const [narrow, setNarrow] = useState(() => window.matchMedia(q).matches);
  useEffect(() => {
    const m = window.matchMedia(q);
    const on = () => setNarrow(m.matches);
    m.addEventListener("change", on);
    return () => m.removeEventListener("change", on);
  }, []);
  return narrow;
}

export function LibraryScreen() {
  const view = useUI((s) => s.view);
  const inspectorOpen = useUI((s) => s.inspectorOpen);
  const selectedUid = useUI((s) => s.selectedUid);
  const narrow = useNarrow();
  const searchRef = useRef<HTMLInputElement>(null);

  const isBrowse = view.kind === "node" || (view.kind === "list" && view.list !== "review");

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const s = useUI.getState();
      const modKey = e.metaKey || e.ctrlKey;
      if (modKey && e.key.toLowerCase() === "f") {
        if (!isBrowse) s.go({ kind: "list", list: "all" });
        e.preventDefault();
        setTimeout(() => searchRef.current?.focus(), 0);
      } else if (modKey && e.key === ",") {
        e.preventDefault();
        s.openSheet("settings"); // ignored while a locked sheet (organizing) is open
      } else if (modKey && e.key.toLowerCase() === "i" && isBrowse) {
        e.preventDefault();
        s.toggleInspector();
      } else if (e.key === " " && !modKey && !isTyping(e.target) && isBrowse) {
        if (s.sheet === "preview") {
          e.preventDefault();
          s.openSheet(null);
        } else if (!s.sheet && s.selectedUid && !isForControl(e)) {
          e.preventDefault();
          s.openSheet("preview");
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isBrowse]);

  return (
    <>
      <SplitView sidebar={<LibrarySidebar />} inspector={isBrowse && inspectorOpen && (!narrow || selectedUid) ? <Inspector /> : undefined}>
        {view.kind === "history" ? <HistoryScreen /> : isBrowse ? <BrowseView ref={searchRef} /> : <ReviewScreen />}
      </SplitView>
      <OrganizeSheet />
      <SettingsSheet />
      <QuickPreview />
      <PendingPrompt />
    </>
  );
}
