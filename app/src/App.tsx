import { QueryClientProvider } from "@tanstack/react-query";
import { queryClient } from "./api/queries";
import { LibraryScreen } from "./screens/library/LibraryScreen";
import { OpenProblemDialog } from "./screens/welcome/OpenProblemDialog";
import { Welcome } from "./screens/welcome/Welcome";
import { useThumbEvents } from "./state/covers";
import { useUI } from "./state/store";
import { useMenuEvents } from "./state/useMenuEvents";
import { useLookupEvents } from "./state/useLookupEvents";
import { useCloudEvents } from "./state/cloud";
import { useScanEvents } from "./state/useScanEvents";
import { useUpdates } from "./state/updates";
import { ErrorBoundary, ToastViewport, TooltipProvider } from "./ui";

/** Root: providers + a tiny state-based router (welcome ↔ library). */
export function App() {
  const library = useUI((s) => s.library);
  useMenuEvents();
  useScanEvents();
  useLookupEvents();
  useCloudEvents();
  useThumbEvents();
  useUpdates();
  return (
    <ErrorBoundary>
      <QueryClientProvider client={queryClient}>
        <TooltipProvider>
          {library ? <LibraryScreen key={library.root} /> : <Welcome />}
          <OpenProblemDialog />
          <ToastViewport />
        </TooltipProvider>
      </QueryClientProvider>
    </ErrorBoundary>
  );
}
