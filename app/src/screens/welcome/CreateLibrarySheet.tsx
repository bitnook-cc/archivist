import { useMutation } from "@tanstack/react-query";
import { Check, Folder } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import { invalidateLibrary, usePresets } from "../../api/queries";
import { basename } from "../../lib/format";
import { presetMeta } from "../../lib/presets";
import { useUI } from "../../state/store";
import { Button, Dialog, ExamplePath, TextField, toast, Truncate } from "../../ui";
import logo from "../../../app-icon.svg";

const ORDER = ["comics", "ttrpg", "books", "custom"];

/**
 * Create a library. "Create a library" goes straight to the system folder picker; the sheet
 * itself only appears once a folder is chosen, with one question: what kind of library is this?
 */
export function CreateLibrarySheet({ open, onOpenChange }: { open: boolean; onOpenChange: (o: boolean) => void }) {
  const presets = usePresets();
  const openLibrary = useUI((s) => s.openLibrary);
  const [folder, setFolder] = useState<string | null>(null);
  const [kind, setKind] = useState("comics");
  const [name, setName] = useState("");
  const picking = useRef(false);

  const create = useMutation({
    mutationFn: () => api.libraryCreate(folder!, name.trim(), kind),
    onSuccess: async (lib) => {
      await invalidateLibrary();
      // The first scan (and sorting) starts by itself in the core.
      openLibrary(lib, { firstRun: true });
    },
  });

  async function pick(initial: boolean) {
    if (picking.current) return;
    picking.current = true;
    try {
      const dir = await api.pickFolder("Choose the folder that holds your files");
      // A folder organized with Library Desk is brought in rather than started over.
      const legacy = dir ? await api.legacyDetect(dir).catch(() => null) : null;
      if (dir && legacy) {
        onOpenChange(false);
        useUI.getState().setOpenProblem({ root: dir, outcome: { kind: "legacy", legacy } });
      } else if (dir) {
        setFolder(dir);
        setName(basename(dir));
      } else if (initial) {
        onOpenChange(false);
      }
    } catch (e) {
      toast({ tone: "error", title: "Couldn’t show the folder picker", description: String(e) });
      if (initial) onOpenChange(false);
    } finally {
      picking.current = false;
    }
  }

  useEffect(() => {
    if (open) {
      setFolder(null);
      setName("");
      setKind("comics");
      create.reset(); // no stale error from last time (F9)
      void pick(true);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- reset only when the sheet opens
  }, [open]);

  const submit = () => {
    // One create per click: a double Enter must not send it twice (S1).
    if (name.trim() && !create.isPending) create.mutate();
  };

  const list = [...(presets.data ?? [])].sort((a, b) => ((ORDER.indexOf(a.id) + 99) % 99) - ((ORDER.indexOf(b.id) + 99) % 99));

  return (
    <Dialog
      open={open && !!folder}
      onOpenChange={onOpenChange}
      size="lg"
      locked={create.isPending}
      icon={<img src={logo} alt="" width={36} height={36} />}
      title="What’s in this folder?"
      description="Archivist uses this to suggest tidy folders. Nothing moves until you say so."
      footer={
        <>
          <div className="spacer" />
          <Button variant="secondary" onClick={() => onOpenChange(false)} disabled={create.isPending}>
            Cancel
          </Button>
          <Button variant="primary" onClick={submit} loading={create.isPending} disabled={!name.trim()}>
            Create library
          </Button>
        </>
      }
    >
      <form
        className="create__form"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <div className="type-grid" role="radiogroup" aria-label="Kind of library">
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
                data-autofocus={selected || undefined}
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
                  <span className={["type-card__check", selected && "is-on"].filter(Boolean).join(" ")} aria-hidden>
                    {selected && <Check size={12} strokeWidth={3} />}
                  </span>
                </span>
                <span className="type-card__blurb">{meta.blurb}</span>
                <ExamplePath parts={meta.example} />
              </button>
            );
          })}
        </div>

        <div className="create__details">
          <TextField
            label="Library name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="My Library"
            error={create.isError ? String(create.error) : undefined}
          />
          <div className="field">
            <span className="field__label">Folder</span>
            <div className="create__folder">
              <Folder size={14} aria-hidden />
              <Truncate>{folder ?? ""}</Truncate>
              <button type="button" className="link" onClick={() => pick(false)} disabled={create.isPending}>
                Change…
              </button>
            </div>
          </div>
        </div>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}
