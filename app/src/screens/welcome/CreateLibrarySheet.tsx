import { useMutation } from "@tanstack/react-query";
import { ArrowLeft, Check, Folder, FolderOpen } from "lucide-react";
import { useEffect, useState } from "react";
import { api } from "../../api";
import { invalidateLibrary, usePresets } from "../../api/queries";
import { basename } from "../../lib/format";
import { presetMeta } from "../../lib/presets";
import { useUI } from "../../state/store";
import { Button, Dialog, TextField, Truncate } from "../../ui";

const ORDER = ["comics", "ttrpg", "books", "custom"];

export function CreateLibrarySheet({ open, onOpenChange }: { open: boolean; onOpenChange: (o: boolean) => void }) {
  const presets = usePresets();
  const openLibrary = useUI((s) => s.openLibrary);
  const [step, setStep] = useState<1 | 2>(1);
  const [folder, setFolder] = useState<string | null>(null);
  const [kind, setKind] = useState("comics");
  const [name, setName] = useState("");
  const [picking, setPicking] = useState(false);

  useEffect(() => {
    if (open) {
      setStep(1);
      setFolder(null);
      setName("");
      setKind("comics");
      create.reset(); // no stale error from last time (F9)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- reset only when the sheet opens
  }, [open]);

  const create = useMutation({
    mutationFn: () => api.libraryCreate(folder!, name.trim(), kind),
    onSuccess: async (lib) => {
      await invalidateLibrary();
      // The first scan (and sorting) starts by itself in the core.
      openLibrary(lib, { firstRun: true });
    },
  });

  async function pick() {
    setPicking(true);
    try {
      const dir = await api.pickFolder("Choose a folder for the new library");
      if (dir) {
        setFolder(dir);
        setName(basename(dir));
        setStep(2);
      }
    } finally {
      setPicking(false);
    }
  }

  const list = [...(presets.data ?? [])].sort((a, b) => (ORDER.indexOf(a.id) + 99) % 99 - (ORDER.indexOf(b.id) + 99) % 99);

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      size="lg"
      locked={create.isPending}
      title={step === 1 ? "Create a library" : "What kind of library is this?"}
      description={step === 1 ? "Step 1 of 2 · Choose the folder that holds your files." : "Step 2 of 2 · This decides how folders are arranged. You can change it later."}
      footer={
        step === 2 ? (
          <>
            <Button variant="ghost" icon={<ArrowLeft size={15} />} onClick={() => setStep(1)} disabled={create.isPending}>
              Back
            </Button>
            <div className="spacer" />
            <Button variant="secondary" onClick={() => onOpenChange(false)} disabled={create.isPending}>
              Cancel
            </Button>
            <Button variant="primary" onClick={() => !create.isPending && create.mutate()} loading={create.isPending} disabled={!name.trim()}>
              Create library
            </Button>
          </>
        ) : undefined
      }
    >
      {step === 1 ? (
        <div className="create__pick">
          <div className="create__drop">
            <FolderOpen size={36} strokeWidth={1.5} />
            <p>Your files stay where they are until you choose to organize them.</p>
            <Button variant="primary" size="lg" onClick={pick} loading={picking}>
              Choose folder…
            </Button>
          </div>
          {folder && (
            <p className="create__chosen">
              <Folder size={14} /> <Truncate>{folder}</Truncate>
            </p>
          )}
        </div>
      ) : (
        <form
          className="create__form"
          onSubmit={(e) => {
            e.preventDefault();
            // One create per click: a double Enter must not send it twice (S1).
            if (name.trim() && !create.isPending) create.mutate();
          }}
        >
          <div className="create__folder">
            <Folder size={14} />
            <Truncate>{folder ?? ""}</Truncate>
            <button type="button" className="link" onClick={pick}>Change</button>
          </div>

          <div className="type-grid" role="radiogroup" aria-label="Library type">
            {list.map((p) => {
              const meta = presetMeta(p.id);
              const Icon = meta.icon;
              const selected = p.id === kind;
              return (
                <button
                  key={p.id}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  className={["type-card", selected && "is-selected"].filter(Boolean).join(" ")}
                  onClick={() => setKind(p.id)}
                  onKeyDown={(e) => {
                    const i = list.findIndex((x) => x.id === kind);
                    const d = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
                    if (d) {
                      e.preventDefault();
                      const n = list[(i + d + list.length) % list.length];
                      setKind(n.id);
                      (e.currentTarget.parentElement?.querySelector(`[data-id="${n.id}"]`) as HTMLElement | null)?.focus();
                    }
                  }}
                  data-id={p.id}
                  tabIndex={selected ? 0 : -1}
                >
                  <span className="type-card__head">
                    <span className="type-card__icon"><Icon size={18} /></span>
                    <strong>{p.label}</strong>
                    {selected && <Check size={16} className="type-card__check" />}
                  </span>
                  <span className="type-card__blurb">{meta.blurb}</span>
                  <span className="type-card__example" aria-label={`Example: ${meta.example.join(" / ")}`}>
                    {meta.example.map((seg, i) => (
                      <span key={i} className={i === meta.example.length - 1 ? "is-file" : undefined}>
                        {seg}
                        {i < meta.example.length - 1 && <span className="sep"> / </span>}
                      </span>
                    ))}
                  </span>
                </button>
              );
            })}
          </div>

          <TextField
            label="Library name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="My Library"
            error={create.isError ? String(create.error) : undefined}
          />
          <button type="submit" hidden />
        </form>
      )}
    </Dialog>
  );
}
