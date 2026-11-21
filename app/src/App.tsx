import { QueryClientProvider } from "@tanstack/react-query";
import { queryClient } from "./api/queries";
import { LibraryScreen } from "./screens/library/LibraryScreen";
import { Welcome } from "./screens/welcome/Welcome";
import { useUI } from "./state/store";
import { useMenuEvents } from "./state/useMenuEvents";
import { ToastViewport, TooltipProvider } from "./ui";

/** Root: providers + a tiny state-based router (welcome ↔ library). */
export function App() {
  const library = useUI((s) => s.library);
  useMenuEvents();
  return (
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        {library ? <LibraryScreen key={library.root} /> : <Welcome />}
        <ToastViewport />
      </TooltipProvider>
    </QueryClientProvider>
  );
}
