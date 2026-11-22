import "./lib/polyfills";
import React from "react";
import ReactDOM from "react-dom/client";
import { setQuietErrors } from "./ui";
import { App } from "./App";
import { isInterrupted, loadBackend } from "./api";
import { isNotAdopted } from "./state/adopt";

// An interrupted organize is answered by its prompt (finish / put everything back), not an error toast.
// Nor is "Not now" to finishing a run another computer started.
setQuietErrors((t) => isInterrupted(t.description) || isNotAdopted(t.description));

// A file dropped on the window must not replace the app with that file (S14).
for (const type of ["dragover", "drop"]) window.addEventListener(type, (e) => e.preventDefault());

void loadBackend().then(() => {
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
});
