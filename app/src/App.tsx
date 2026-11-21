import { QueryClientProvider } from "@tanstack/react-query";
import { queryClient } from "./api/queries";
import { LibraryScreen } from "./screens/library/LibraryScreen";
import { OpenProblemDialog } from "./screens/welcome/OpenProblemDialog";
import { Welcome } from "./screens/welcome/Welcome";
import { useUI } from "./state/store";
import { useMenuEvents } from "./state/useMenuEvents";
import { useScanEvents } from "./state/useScanEvents";
import { ErrorBoundary, ToastViewport, TooltipProvider } from "./ui";

/** Root: providers + a tiny state-based router (welcome ↔ library). */
export function App() {
  const library = useUI((s) => s.library);
  useMenuEvents();
  useScanEvents();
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
