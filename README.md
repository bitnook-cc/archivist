<p align="center"><img src="app/app-icon.svg" width="112" alt="Archivist logo"></p>

# Archivist

A desktop app (macOS and Windows) that turns any folder into an organized document
library: comics, tabletop RPGs, books, or your own hierarchy. It analyzes the files,
builds a tag ontology, and files everything according to a schema such as
*Publisher › Series › Volume* or *Game system › Edition › Category › Product*.

**Status:** 1.0. The design is in [docs/design.md](docs/design.md); the review that
preceded the release is in [docs/review.md](docs/review.md).

## Features

- **Libraries in any folder.** A library keeps its configuration and catalog in
  `.archivist/` inside the folder, so it can be moved, copied or synced (Dropbox,
  OneDrive, iCloud Drive) and is opened from one computer at a time. Automatic catalog
  snapshots, with restore.
- **Fast, content-addressed scans.** Files are identified by their BLAKE3 hash: renames,
  moves, duplicates and cloud placeholders are recognized, and rescans with a warm stat
  cache take seconds.
- **Analysis and review.** Metadata from ComicInfo, EPUB OPF and PDF info plus folder
  and file names becomes a proposed tag hierarchy and a suggested place for every item.
  You confirm, rename, merge or reject places, and accept suggestions one by one or all
  the confident ones at once.
- **Organize with undo.** A preview shows every move; files are moved with no-replace
  semantics through a crash-safe journal and can be put back. An interrupted run is
  offered for finishing or putting back.
- **Covers.** Thumbnails from CBZ, EPUB, PDF and image files, cached by content. Books
  without a cover of their own can get one from Open Library (by ISBN) when you run that
  look-up; you choose per item which cover to show.
- **Look-ups (optional).** Ask Open Library, an OpenAI-compatible AI model (Ollama,
  LM Studio, OpenAI, …) or your own script about your files. A look-up defined in a
  library runs only after you allowed it on this computer; API keys stay in the system
  keychain.
- **Search inside books (CLI, first milestone).** `archivist index` reads the text of
  your PDFs into a search index on this computer; `archivist search` finds pages across
  the library, filtered by place, tags, type or reading status, and cites the exact
  file and page.
- **Desktop app and CLI.** Everything the app does, the `archivist` command does too.
- **Updates.** The app checks quietly once a day and offers "Restart to update".

## Run the app

```sh
cd app
npm install
npm run tauri dev        # the desktop app with hot reload
```

`npm run dev` alone runs the frontend in a browser against an in-memory mock (for UI
work; `?demo=interrupted,lookups,…` switches are listed in `app/src/api/mock/index.ts`).

## CLI quickstart

```sh
cargo install --path crates/archivist-cli      # or: cargo run -p archivist-cli -- <command>
archivist types                                # built-in library types
archivist init ~/Comics --type comics
cd ~/Comics
archivist scan && archivist analyze
archivist suggestions
archivist accept --all-above 0.8
archivist plan && archivist organize           # preview, then move files into place
archivist undo --last                          # put the last run back
archivist history
archivist providers                            # look-ups, and whether this computer allowed them
archivist recent                               # recently opened libraries (shared with the app)
archivist delete-library                       # forget the library (.archivist and its index); files stay
archivist info                                 # configuration and location warnings
archivist index --on                           # search inside books: index the PDFs' text here
archivist search "ice dragon" lair             # pages, grouped by book, with citations
archivist page b3:<hash>#p=12                  # the stored text of a cited page
```

`--force-open` opens a library that another computer seems to have open (only if that
computer is off or crashed, or the sync is behind).

Commands that only read (`info`, `ls`, `stats`, `dups`, `tree`, `suggestions`,
`history`, `search`, `page`) also work while the app has the library open, and so does
`index`, which writes only the search index; the others need it closed first.

Search inside books needs the PDF helper (`ARCHIVIST_PDFIUM` and
`ARCHIVIST_RENDER_HELPER`, as for covers); the index lives on this computer only:
`%LOCALAPPDATA%\Archivist\indexes` on Windows, `~/Library/Caches/Archivist/indexes` on
macOS, `~/.cache/archivist/indexes` on Linux.

## Where settings live

- **Per library:** `.archivist/library.toml` (schema, filing, skip rules, look-up
  definitions) and the catalog, inside the library folder.
- **Per user:** one folder shared by the app and the CLI, holding the machine id, which
  look-ups this computer allowed (`provider-approvals.json`) and the recent libraries
  (`recent.json`):
  - Windows: `%APPDATA%\Archivist`
  - macOS: `~/Library/Application Support/Archivist`
  - Linux: `~/.config/archivist`

  Set `ARCHIVIST_HOME` to use another folder (the tests do).
- **API keys:** the system keychain (macOS Keychain, Windows Credential Manager).
- Window size and position are kept by the app itself.

## Layout

| Path | What |
|------|------|
| `crates/archivist-core` | all domain logic (no UI) |
| `crates/archivist-cli` | `archivist` command-line tool |
| `app/` | Tauri 2 desktop app: React + TypeScript frontend, `src-tauri/` Rust shell |
| `presets/` | built-in library types |
| `docs/` | design, review, release notes |

## Prerequisites

- Rust (stable, via [rustup](https://rustup.rs))
- Node.js 20+
- Windows: Visual Studio Build Tools with the C++ workload; WebView2 (preinstalled on Windows 11)
- macOS: Xcode Command Line Tools (`xcode-select --install`)

## Develop

```sh
cd app && npm install && npm run build   # the shell's tests need the built frontend once
cd .. && cargo test --workspace          # core, CLI and app-shell tests
cd app && npm test && npm run lint
```

## Release build

```sh
cd app
npm run tauri build      # .dmg/.app on macOS, .msi/NSIS installer on Windows
```
