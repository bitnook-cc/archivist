/// <reference types="vitest/config" />
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

/**
 * Two patches to foliate-js (the EPUB reader), applied when it is bundled:
 * - It gives every book page frame `sandbox="allow-same-origin allow-scripts"`. The app picks the
 *   sandbox itself (`frameSandbox` in reader/sanitize.ts): without scripts wherever the engine
 *   allows it (F10).
 * - A regular expression with a lookbehind, which Safari before 16.4 can't even parse (F12),
 *   becomes an equivalent one without.
 * The build fails if foliate changes, so a patch can't silently lapse.
 */
function foliatePatches(): Plugin {
  const SANDBOX = "setAttribute('sandbox', 'allow-same-origin allow-scripts')";
  const LOOKBEHIND = ".replace(/(?<=[{\\s;])-epub-/gi, '')";
  return {
    name: "archivist-foliate-patches",
    enforce: "pre",
    transform(code, id) {
      const file = /foliate-js[\\/](paginator|fixed-layout)\.js$/.exec(id.split("?")[0])?.[1];
      if (!file) return null;
      if (!code.includes(SANDBOX)) throw new Error(`foliate-js changed: no frame sandbox to patch in ${id}`);
      let out = code.replaceAll(SANDBOX, "setAttribute('sandbox', globalThis.__archivistFrameSandbox ?? 'allow-same-origin')");
      if (file === "paginator") {
        if (!out.includes(LOOKBEHIND)) throw new Error(`foliate-js changed: no lookbehind to patch in ${id}`);
        out = out.replace(LOOKBEHIND, () => ".replace(/([{\\s;])-epub-/gi, '$1')");
      }
      if (/\(\?<[=!]/.test(out)) throw new Error(`foliate-js: a lookbehind Safari 15 can't parse is left in ${id}`);
      return out;
    },
  };
}

// Tauri expects a fixed port and serves the built files from ../dist.
export default defineConfig({
  plugins: [react(), foliatePatches()],
  // Served as is in development too, so the sandbox patch above applies there.
  optimizeDeps: { exclude: ["foliate-js"] },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    target: ["es2021", "chrome105", "safari15"],
    outDir: "dist",
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
