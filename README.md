<p align="center"><img src="app/app-icon.svg" width="112" alt="Archivist logo"></p>

# Archivist

A desktop app (macOS and Windows) that turns any folder into an organized document
library: comics, tabletop RPGs, books, or your own hierarchy. It analyzes the files,
builds a tag ontology, and files everything according to a schema such as
*Publisher › Series › Volume* or *Game system › Edition › Category › Product*.

**Status:** rewrite in progress. Milestones M0–M3 are done in the core and the CLI
(scaffold; library + catalog + incremental scan; extraction, ontology inference and
review; plan / apply / undo with crash-safe journals). The desktop app (M4–M5) is being
wired to them. The design is in [docs/design.md](docs/design.md), open review findings
in [docs/review.md](docs/review.md). The original Python prototype ("Library Desk")
lives in [legacy/](legacy/) for reference.

What works today, from the `archivist` CLI:

- `init` a library in any folder (`--type comics|ttrpg|books|custom`), `info` (with
  sync-folder, network-share and conflict-copy warnings), `types`.
- `scan`: content-addressed (BLAKE3) incremental scans; renames, moves, duplicates and
  cloud placeholders are recognized; `ls`, `dups`, `stats`.
- `analyze`: metadata extraction (ComicInfo, EPUB OPF, PDF info), a proposed ontology
  and a suggested place per item; `tree`, `suggestions`, `accept`, `reject`,
  `assign` (`--teach` to file similar items the same way), `node`
  rename/merge/move/confirm/reject/alias.
- `plan` (preview, including duplicates left in place), `organize` (move files to
  their template paths), `undo`, `history`, `resume`.
- `backups` and `restore` for the automatic catalog snapshots.

A library can live in Dropbox, OneDrive or iCloud Drive, but is opened from one
computer at a time (`--force-open` overrides a stale "open on another computer" stamp).

## Layout

| Path | What |
|------|------|
| `crates/archivist-core` | all domain logic (no UI) |
| `crates/archivist-cli` | `archivist` command-line tool |
| `app/` | Tauri 2 desktop app: React + TypeScript frontend, `src-tauri/` Rust shell |
| `presets/` | built-in library types |
| `docs/` | design and notes |

## Prerequisites

- Rust (stable, via [rustup](https://rustup.rs))
- Node.js 20+
- Windows: Visual Studio Build Tools with the C++ workload; WebView2 (preinstalled on Windows 11)
- macOS: Xcode Command Line Tools (`xcode-select --install`)

## Develop

```sh
cd app
npm install
npm run tauri dev        # run the desktop app with hot reload
```

```sh
cargo test --workspace   # core, CLI and app-shell tests (build the frontend once first: cd app && npm run build)
cargo run -p archivist-cli -- types
cargo run -p archivist-cli -- init path/to/folder --type comics
cd path/to/folder
archivist scan && archivist analyze     # (or cargo run -p archivist-cli -- …)
archivist suggestions
archivist accept --all-above 0.8
archivist plan && archivist organize
archivist info
```

## Release build

```sh
cd app
npm run tauri build      # .dmg/.app on macOS, .msi/NSIS installer on Windows
```
