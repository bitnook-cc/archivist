import { QueryClientProvider } from "@tanstack/react-query";
import { useEffect, useRef, type ReactNode } from "react";
import { queryClient } from "./api/queries";
import { LibraryScreen } from "./screens/library/LibraryScreen";
import { RemoveFolderDialog } from "./screens/settings/AdditionalFolders";
import { DeleteLibraryDialog } from "./screens/settings/DeleteLibrary";
import { CreateLibrarySheet } from "./screens/welcome/CreateLibrarySheet";
import { OpenProblemDialog } from "./screens/welcome/OpenProblemDialog";
import { Welcome } from "./screens/welcome/Welcome";
import { ReaderTabs } from "./screens/reader/ReaderTabs";
import { useThumbEvents } from "./state/covers";
import { useUI } from "./state/store";
import { useNavigationInput } from "./state/navigation";
import { useMenuEvents } from "./state/useMenuEvents";
import { useLookupEvents } from "./state/useLookupEvents";
import { useCloudEvents } from "./state/cloud";
import { useIndexEvents } from "./state/indexing";
import { useScanEvents } from "./state/useScanEvents";
import { useAssistantEvents } from "./state/useAssistantEvents";
import { useSuggested } from "./state/useSuggested";
import { useRecentDocuments } from "./state/recentDocuments";
import { useAutoScan } from "./state/useAutoScan";
import { useTakenOver } from "./state/useTakenOver";
import { useUpdates } from "./state/updates";
import { ErrorBoundary, ToastViewport, TooltipProvider } from "./ui";

/**
 * While another library opens, the screen that is still showing takes no clicks or keys (S13):
 * an action meant for it must never land on the library that is opening.
 */
export function SwitchGuard({ children }: { children: ReactNode }) {
  const switching = useUI((s) => s.switching);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    // React 18 doesn't know `inert` as a property.
    if (switching) el.setAttribute("inert", "");
    else el.removeAttribute("inert");
  }, [switching]);
  return (
    <div ref={ref} className={switching ? "app-switch is-switching" : "app-switch"} aria-busy={switching || undefined}>
      {children}
    </div>
  );
}

/** Root: providers + a tiny state-based router (welcome ↔ library). */
export function App() {
  const library = useUI((s) => s.library);
  const sheet = useUI((s) => s.sheet);
  const openSheet = useUI((s) => s.openSheet);
  useMenuEvents();
  useNavigationInput();
  useScanEvents();
  useAssistantEvents();
  useSuggested();
  useRecentDocuments();
  useTakenOver();
  useAutoScan();
  useLookupEvents();
  useCloudEvents();
  useIndexEvents();
  useThumbEvents();
  useUpdates();
  return (
    <ErrorBoundary>
      <QueryClientProvider client={queryClient}>
        <TooltipProvider>
          {library && <ReaderTabs />}
          <SwitchGuard>{library ? <LibraryScreen key={library.root} /> : <Welcome />}</SwitchGuard>
          {/* Over the open library, which stays until the new one is created. */}
          <CreateLibrarySheet open={sheet === "create"} onOpenChange={(o) => openSheet(o ? "create" : null)} />
          <OpenProblemDialog />
          <DeleteLibraryDialog />
          <RemoveFolderDialog />
          <ToastViewport />
        </TooltipProvider>
      </QueryClientProvider>
    </ErrorBoundary>
  );
}
