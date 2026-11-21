# Archivist

A desktop app (macOS and Windows) that turns any folder into an organized document
library: comics, tabletop RPGs, books, or your own hierarchy. It analyzes the files,
builds a tag ontology, and files everything according to a schema such as
*Publisher › Series › Volume* or *Game system › Edition › Category › Product*.

**Status:** early rewrite (milestone M0, scaffold). The design is in
[docs/design.md](docs/design.md). The original Python prototype ("Library Desk")
lives in [legacy/](legacy/) for reference.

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
cargo test --workspace   # core + CLI tests (build the frontend once first: cd app && npm run build)
cargo run -p archivist-cli -- types
cargo run -p archivist-cli -- init path/to/folder --type comics
cargo run -p archivist-cli -- info path/to/folder
```

## Release build

```sh
cd app
npm run tauri build      # .dmg/.app on macOS, .msi/NSIS installer on Windows
```
