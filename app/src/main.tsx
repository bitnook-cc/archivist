import "./lib/polyfills";
import React from "react";
import ReactDOM from "react-dom/client";
import { setQuietErrors } from "./ui";
import { App } from "./App";
import { isInterrupted, loadBackend } from "./api";

// An interrupted organize is answered by its prompt (finish / put everything back), not an error toast.
setQuietErrors((t) => isInterrupted(t.description));

void loadBackend().then(() => {
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
});
