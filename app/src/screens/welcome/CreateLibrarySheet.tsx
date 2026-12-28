import { useMutation } from "@tanstack/react-query";
import { Check, Folder } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api, type FolderGuess } from "../../api";
import { usePresets } from "../../api/queries";
import { basename, plural } from "../../lib/format";
import { presetMeta } from "../../lib/presets";
import { whileSwitching } from "../../state/openFlow";
import { useUI } from "../../state/store";
import { Button, Dialog, ExamplePath, Switch, TextField, toast, Truncate } from "../../ui";
import logo from "../../../app-icon.svg";

const MOSTLY: Record<NonNullable<FolderGuess["mostly"]>, string> = { videos: "videos", comics: "comics", ebooks: "eBooks", pdfs: "PDFs", images: "pictures", audio: "sound files" };

/** "Mostly videos: Movies fits." — what the folder's files say, or null when they say nothing. */
export function guessText(g: FolderGuess | null, label?: string): string | null {
  if (!g) return null;
  if (!g.files) return "No comics, books or videos found in this folder yet.";
  if (!g.mostly) return "This folder holds different kinds of files. Choose what you want to list.";
  const what = `Mostly ${MOSTLY[g.mostly]} (${plural(g.count, "file")})`;
  return label ? `${what}: ${label} fits.` : `${what}. Choose what they are.`;
}

const ORDER = ["comics", "ttrpg", "books", "movies", "tv", "custom"];

/**
 * Create a library. "Create a library" goes straight to the system folder picker; the sheet
 * itself only appears once a folder is chosen, with one question: what kind of library is this?
 */
export function CreateLibrarySheet({ open, onOpenChange }: { open: boolean; onOpenChange: (o: boolean) => void }) {
  const presets = usePresets();
  const openLibrary = useUI((s) => s.openLibrary);
  const [folder, setFolder] = useState<string | null>(null);
  /** Nothing is chosen until the folder says what fits, or the user does. */
  const [kind, setKind] = useState<string | null>(null);
  const [guess, setGuess] = useState<FolderGuess | null>(null);
  /** The user chose: a guess that comes in later doesn’t change it. */
  const chosen = useRef(false);
  const [name, setName] = useState("");
  // Moving files is opt-in: off, Archivist sorts them only in its own lists.
  const [organize, setOrganize] = useState(false);
  const picking = useRef(false);
  /** Tells the answer for this folder from one for a folder picked before. */
  const asked = useRef(0);

  const create = useMutation({
    // While it is being created, a library on screen takes no input (S13).
    mutationFn: () => whileSwitching(() => api.libraryCreate(folder!, name.trim(), kind!, organize)),
    onSuccess: (lib) => {
      // The first scan (and sorting) starts by itself in the core. Opening it drops the
      // previous library's cache; nothing of the new one is cached yet (F4).
      openLibrary(lib, { firstRun: true });
    },
  });

  async function pick(initial: boolean) {
    if (picking.current) return;
    picking.current = true;
    try {
      const dir = await api.pickFolder("Choose the folder that holds your files");
      if (dir) {
        setFolder(dir);
        setName(basename(dir));
        setGuess(null);
        const mine = ++asked.current;
        api
          .folderGuess(dir)
          .then((g) => {
            if (mine !== asked.current) return;
            setGuess(g);
            if (!chosen.current) setKind(g.kind);
          })
          .catch(() => undefined);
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
      setKind(null);
      setGuess(null);
      chosen.current = false;
      asked.current++;
      setOrganize(false);
      create.reset(); // no stale error from last time (F9)
      void pick(true);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- reset only when the sheet opens
  }, [open]);

  const submit = () => {
    // One create per click: a double Enter must not send it twice (S1).
    if (name.trim() && kind && !create.isPending) create.mutate();
  };

  const choose = (id: string) => {
    chosen.current = true;
    setKind(id);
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
      description="Archivist reads your files the way this kind of collection is usually named, and makes them searchable. Nothing moves unless you ask."
      footer={
        <>
          <div className="spacer" />
          <Button variant="secondary" onClick={() => onOpenChange(false)} disabled={create.isPending}>
            Cancel
          </Button>
          <Button variant="primary" onClick={submit} loading={create.isPending} disabled={!name.trim() || !kind} title={kind ? undefined : "Choose what’s in this folder first"}>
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
        {guess && (
          <p className="create__guess" role="status">
            {guessText(guess, list.find((p) => p.id === guess.kind)?.label)}
          </p>
        )}
        <div className="type-grid" role="radiogroup" aria-label="Kind of library">
          {list.map((p, index) => {
            const meta = presetMeta(p.id);
            const Icon = meta.icon;
            const selected = p.id === kind;
            return (
              <button
                key={p.id}
                type="button"
                role="radio"
                aria-checked={selected}
                data-autofocus={selected || (!kind && index === 0) || undefined}
                className={["type-card", selected && "is-selected"].filter(Boolean).join(" ")}
                onClick={() => choose(p.id)}
                onKeyDown={(e) => {
                  const i = Math.max(0, list.findIndex((x) => x.id === (kind ?? p.id)));
                  const d = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
                  if (d) {
                    e.preventDefault();
                    const n = list[(i + d + list.length) % list.length];
                    choose(n.id);
                    (e.currentTarget.parentElement?.querySelector(`[data-id="${n.id}"]`) as HTMLElement | null)?.focus();
                  }
                }}
                data-id={p.id}
                tabIndex={selected || (!kind && index === 0) ? 0 : -1}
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
        <div className="create__organize">
          <div>
            <span className="field__label">Move files into folders</span>
            <p className="field__hint">
              Off, your files stay where they are and Archivist sorts them only in its own lists. On, it can also move them into tidy folders when you say so. You can change this later in Library settings.
            </p>
          </div>
          <Switch label="Move files into folders" checked={organize} onChange={setOrganize} />
        </div>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}
