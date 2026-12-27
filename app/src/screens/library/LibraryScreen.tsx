import { useEffect, useRef, useSyncExternalStore } from "react";
import { useUI } from "../../state/store";
import { SplitView } from "../../ui";
import { HistoryScreen } from "../history/HistoryScreen";
import { OrganizeSheet } from "../organize/OrganizeSheet";
import { ReviewScreen } from "../review/ReviewScreen";
import { SettingsSheet } from "../settings/SettingsSheet";
import { BrowseView } from "./BrowseView";
import { CloudConfirm } from "./CloudActions";
import { BulkTagDialogs } from "./BulkTag";
import { Inspector, InspectorStrip } from "./Inspector";
import { LibrarySidebar } from "./LibrarySidebar";
import { QuickPreview } from "./QuickPreview";
import { RemoveMissingDialog } from "./RemoveMissing";
import { PendingPrompt } from "../organize/PendingPrompt";
import { AdoptConfirm } from "../organize/AdoptConfirm";
import { Reader } from "../reader/Reader";
import { useReader } from "../../state/reader";
import { useOnShows } from "./useItemList";
import { isForControl } from "../../lib/keys";
import "./library.css";

function isTyping(el: EventTarget | null) {
  const t = el as HTMLElement | null;
  return !!t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable);
}

/** Below this width the Details panel floats over the content (library.css), so it reflows nothing. */
const SIDE_BY_SIDE = "(min-width: 1100px)";
const subscribeWide = (cb: () => void) => {
  const mq = window.matchMedia?.(SIDE_BY_SIDE);
  mq?.addEventListener("change", cb);
  return () => mq?.removeEventListener("change", cb);
};
const isWide = () => window.matchMedia?.(SIDE_BY_SIDE).matches ?? true;

export function LibraryScreen() {
  const view = useUI((s) => s.view);
  const inspectorOpen = useUI((s) => s.inspectorOpen);
  const selectedUid = useUI((s) => s.selectedUid);
  const wide = useSyncExternalStore(subscribeWide, isWide);
  const searchRef = useRef<HTMLInputElement>(null);
  const organize = useUI((s) => s.library?.organize ?? false);

  // Review and Unsorted are organizing views: with organizing off they are not offered.
  useEffect(() => {
    if (!organize && view.kind === "list" && (view.list === "review" || view.list === "unsorted")) useUI.getState().go({ kind: "list", list: "all" });
  }, [organize, view]);

  const onShows = useOnShows();
  const isBrowse = view.kind === "shows" || view.kind === "show" || view.kind === "node" || view.kind === "folder" || (view.kind === "list" && view.list !== "review");

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // The reader has the keyboard while it is open.
      if (useReader.getState().target) return;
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
      {/* Side by side, the Details panel stays put ("Nothing selected" when empty): selecting must not
          make the covers jump or the list columns resize. In narrow windows it floats over the
          content, so it only comes with a selection. Collapsed, it is a thin strip with the button
          that expands it; collapsing is remembered per view mode. */}
      <SplitView
        sidebar={<LibrarySidebar />}
        inspector={!isBrowse || onShows ? undefined : !inspectorOpen ? <InspectorStrip /> : wide || selectedUid ? <Inspector /> : undefined}
        inspectorCollapsed={isBrowse && !onShows && !inspectorOpen}
      >
        {view.kind === "history" ? <HistoryScreen /> : isBrowse ? <BrowseView ref={searchRef} /> : <ReviewScreen />}
      </SplitView>
      <OrganizeSheet />
      <SettingsSheet />
      <QuickPreview />
      <PendingPrompt />
      <AdoptConfirm />
      <CloudConfirm />
      <BulkTagDialogs />
      <RemoveMissingDialog />
      <Reader />
    </>
  );
}
