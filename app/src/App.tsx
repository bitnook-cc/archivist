import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type LibraryInfo, type PresetInfo } from "./api";

// M0 welcome screen: create or open a library and show its schema.
export function App() {
  const [version, setVersion] = useState("");
  const [presets, setPresets] = useState<PresetInfo[]>([]);
  const [kind, setKind] = useState("comics");
  const [library, setLibrary] = useState<LibraryInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.coreVersion().then(setVersion);
    api.presets().then(setPresets);
  }, []);

  async function pickFolder(title: string) {
    const dir = await open({ directory: true, title });
    return typeof dir === "string" ? dir : null;
  }

  async function run(action: () => Promise<LibraryInfo>) {
    setError(null);
    try {
      setLibrary(await action());
    } catch (e) {
      setError(String(e));
    }
  }

  async function create() {
    const dir = await pickFolder("Choose a folder for the new library");
    if (!dir) return;
    const name = dir.split(/[\\/]/).filter(Boolean).pop() ?? "Library";
    await run(() => api.libraryCreate(dir, name, kind));
  }

  async function openExisting() {
    const dir = await pickFolder("Open a library folder");
    if (dir) await run(() => api.libraryOpen(dir));
  }

  return (
    <main className="welcome">
      <h1>Archivist</h1>
      <p className="muted">Organize any document library.</p>

      <section className="card">
        <h2>New library</h2>
        <div className="presets">
          {presets.map((p) => (
            <label key={p.id} className={p.id === kind ? "preset selected" : "preset"}>
              <input
                type="radio"
                name="kind"
                value={p.id}
                checked={p.id === kind}
                onChange={() => setKind(p.id)}
              />
              <strong>{p.label}</strong>
              <span className="muted">{p.description}</span>
            </label>
          ))}
        </div>
        <div className="actions">
          <button onClick={create}>Create library…</button>
          <button className="secondary" onClick={openExisting}>
            Open library…
          </button>
        </div>
      </section>

      {error && <p className="error">{error}</p>}

      {library && (
        <section className="card">
          <h2>{library.name}</h2>
          <dl>
            <dt>Type</dt>
            <dd>{library.kind}</dd>
            <dt>Folder</dt>
            <dd>{library.root}</dd>
            <dt>Hierarchy</dt>
            <dd>{library.levels.join(" › ")}</dd>
            <dt>Template</dt>
            <dd>
              <code>{library.template}</code>
            </dd>
          </dl>
        </section>
      )}

      <footer className="muted">core {version}</footer>
    </main>
  );
}
