<p align="center"><img src="app/app-icon.svg" width="112" alt="Archivist logo"></p>

<h1 align="center">Archivist</h1>

<p align="center">
  <strong>A library manager for your comics, game books, movies and documents.</strong><br>
  Archivist turns any folder of PDFs, EPUBs and comics into a library you can browse, tag, read and search, on macOS and Windows.
</p>

<p align="center">
  <a href="https://github.com/bitnook-cc/archivist/releases/latest"><strong>Download the latest release</strong></a>
  ·
  <a href="#see-it-in-action">Watch the tour</a>
  ·
  <a href="#features">Features</a>
  ·
  <a href="#for-developers">Build from source</a>
  ·
  <a href="LICENSE">MIT License</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/library-comics-dark.png">
    <img src="docs/images/library-comics.png" alt="A comics library in Archivist: publishers and folders in the sidebar, covers in a grid, and the details of the selected volume" width="900">
  </picture>
</p>

https://github.com/user-attachments/assets/1d91416e-5bd7-461b-8074-ffb697e2a03f

## What it does

Most collections start as a folder that grew: downloads, bundles, a dozen naming styles,
the same book twice. Archivist reads that folder and makes it a library, **without locking
your files away**. They stay ordinary files in ordinary folders. Archivist keeps its catalog
next to them, in a small `.archivist` folder.

- **See everything.** Covers, series, volumes, editions and tags for every file, and the
  folders as they are on disk.
- **Read in the app.** PDFs, EPUBs, comics and images open in tabs, and the app remembers
  your place.
- **Keep your movies and shows too.** Archivist recognizes them by their file names, reads
  `.nfo` files and posters, and remembers what you watched. They play in your own video player.
- **More than one folder.** A library can take in folders from other places, such as a second
  drive: Library settings › General › Folders.
- **Always up to date.** While a library is open, Archivist notices added, changed and
  removed files and scans by itself.
- **Find anything.** Search titles, search inside every book, or press Ctrl+F in an open
  document.
- **Tag in bulk.** Tag a selection, a whole folder, or each subfolder by its name, after a
  quick review.
- **Sorted without moving a file.** Archivist works out the publisher, series, show or author
  of every item, and asks you only where it isn't sure. If you want, it can also move the
  files into matching folders such as *Publisher › Series › Volume*, with a preview and undo.

Built-in library types: **Comics** (Publisher › Series › Volume), **Tabletop RPGs** (Game
system › Edition › Category › Product), **Books** (Author › Series › Book), **Movies**, **TV shows**
(Show › Season › Episode), or a **Custom** hierarchy of your own.

## Features

### Browse by what's in the books, or by folder

<img src="docs/images/library-folders.png" alt="A tabletop RPG library: game systems and folders in the sidebar, the D&D folder's books in a grid, and the details panel" width="900">

- Covers come from inside each file (CBZ, CBR and CB7 comics, EPUB, PDF, images). Books without a cover of
  their own can get one from Open Library.
- The sidebar lists your publishers, game systems or authors, and the library's real
  folders on disk.
- Tag filters, reading status (Not started / Reading / Read), duplicates and missing files
  are each a click away.
- Back and forward work as in a browser: the mouse's back and forward buttons,
  Alt+← / Alt+→ (⌘[ / ⌘] on a Mac), or the View menu.

### Tag many items at once

<img src="docs/images/tag-by-subfolder.png" alt="Tag by subfolder: each subfolder of D&D becomes an edition tag, with editable values and item counts, before anything is applied" width="900">

- **Add or remove a tag** on everything you selected.
- **Tag a folder:** everything inside it gets the tag.
- **Tag by subfolder:** each folder inside becomes a tag of its own, such as a game system
  or an edition. You review the names first: names Archivist recognizes are matched, and
  unknown ones are left out until you tick them.
- **Keep tagging new files:** a folder rule tags files added later as well. Rules are
  listed in Settings › Tags.

Nothing is guessed silently. Your own tags always win, and a tag you removed stays removed.

### Read, and find words inside any document

<img src="docs/images/reader-find.png" alt="An EPUB open in the reader with Find in this book: “the library” is highlighted, 1 of 4" width="900">

- PDFs, EPUBs, comics and images open in **tabs**. They stay open per library and come back
  when you open it again.
- **Ctrl+F finds words in the open document**, whether or not it has been indexed. You get
  one count for the whole book, and the first match shows while the rest of the book is
  still being searched.
- **Search inside books** across the whole library: Archivist reads the text of your PDFs
  and eBooks once, in the background, and takes you straight to the page. The text stays
  on your computer.

### Review, then organize, with undo

<img src="docs/images/review.png" alt="Needs review: Archivist sorted 11 items and 5 look right, each with its suggested place, and Accept 5 in one go" width="900">

- Archivist reads ComicInfo, EPUB and PDF metadata plus file and folder names, then
  works out a place for every item. What a look-up service or the file itself names for sure
  is placed by itself; you check the rest, a whole show or series at a time.
- Organizing shows every move before it happens. Files are never overwritten, an
  interrupted run can be finished or put back, and every run can be undone. Folders left
  behind can be looked through and moved to the Recycle Bin.
- Files are recognized by their content: renames, moves, duplicates and cloud placeholders
  (Dropbox, OneDrive, iCloud) are handled, and rescans take seconds.

### Plug in online sources and AI tools (optional)

<img src="docs/images/settings-assistant.png" alt="Settings › Assistant: let the assistant read the library's files, progress, and the command to connect Claude Code or Claude Desktop" width="900">

Archivist can ask other sources about items it couldn't place on its own:

- **[Open Library](https://openlibrary.org)** for books: titles, authors, series and covers.
- **[Comic Vine](https://comicvine.gamespot.com)** and **[Metron](https://metron.cloud)**
  for comics: publishers, series and issues.
- **[TMDB](https://www.themoviedb.org)** for movies and TV shows: years, genres, cast, episode
  titles and posters. (This product uses the TMDB API but is not endorsed or certified by TMDB.)
- **An AI model**: OpenAI, Claude, Gemini or OpenRouter with your own API key, Ollama or
  LM Studio on your computer, or any other service that uses the OpenAI format. It is asked
  last, only about what the others don't know, and they then look up what it says.
- **Your own script**, for any other source.

**AI assistants plug in just as easily.** Archivist includes an
[MCP](https://modelcontextprotocol.io) server, so any AI tool that speaks MCP can work
through your library: what each item is, what a map shows, its series and more. That
includes Claude (Claude Desktop and Claude Code), ChatGPT through OpenAI's Codex, and other
MCP clients. Settings › Assistant sets them up with one click, once for all your libraries.

- Suggestions from sources and assistants go through the same review as everything else,
  and an assistant's answers are marked as its own, so you can take them all back.
- Nothing runs until you allowed it on this computer. An assistant reads file contents only
  if you allow it, and API keys stay in the system keychain.

### Yours, on your computer

- A library is a folder you choose. You can move it, copy it or sync it with Dropbox,
  OneDrive or iCloud Drive, and open it from one computer at a time.
- Catalog snapshots are taken automatically and can be restored.
- No account and no cloud service: nothing leaves your computer unless you turn on a
  look-up or connect the assistant.
- Everything the app does, the `archivist` command-line tool does too.

## Install

Download the installer for your system from the
[latest release](https://github.com/bitnook-cc/archivist/releases/latest):

| System | File |
|---|---|
| macOS 11 or newer (Apple Silicon and Intel) | `Archivist_<version>_universal.dmg` |
| Windows 10/11, for your user only (no admin rights) | `Archivist_<version>_x64-setup.exe` |
| Windows, for all users of a PC (managed installs) | `Archivist_<version>_x64_en-US.msi` |

Open Archivist, choose **Create a library**, pick the folder with your files and a library
type. The first scan reads your files. Nothing is moved unless you choose to organize.

---

## For developers

The design is in [docs/design.md](docs/design.md); releases are described in
[docs/RELEASING.md](docs/RELEASING.md).

### Prerequisites

- Rust (stable, via [rustup](https://rustup.rs))
- Node.js 20+
- Windows: Visual Studio Build Tools with the C++ workload; WebView2 (preinstalled on Windows 11)
- macOS: Xcode Command Line Tools (`xcode-select --install`)

### Run the app

```sh
cd app
npm install
npm run tauri dev        # the desktop app with hot reload
```

`npm run dev` alone runs the frontend in a browser against an in-memory mock with demo
libraries (for UI work; `?demo=interrupted,lookups,…` switches are listed in
`app/src/api/mock/index.ts`).

### Test

```sh
cd app && npm install && npm run build   # the shell's tests need the built frontend once
cd .. && cargo test --workspace          # core, CLI and app-shell tests
cd app && npm test && npm run lint
```

### Release build

```sh
cd app
npm run tauri build      # .dmg/.app on macOS, .msi/NSIS installer on Windows
```

Installers built this way need the PDF helper for PDF covers and pages; see
[docs/RELEASING.md](docs/RELEASING.md).

### CLI quickstart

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
archivist folder add E:\Films                  # more folders in this library (also: list, locate, remove)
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

### Where settings live

- **Per library:** `.archivist/library.toml` (schema, filing, skip rules, look-up
  definitions) and the catalog, inside the library folder.
- **Per computer:** where a library's additional folders are (`library-folders.json`), beside
  the search indexes' folder.
- **Per user:** one folder shared by the app and the CLI, holding the machine id, which
  look-ups this computer allowed (`provider-approvals.json`) and the recent libraries
  (`recent.json`):
  - Windows: `%APPDATA%\Archivist`
  - macOS: `~/Library/Application Support/Archivist`
  - Linux: `~/.config/archivist`

  Set `ARCHIVIST_HOME` to use another folder (the tests do).
- **API keys:** the system keychain (macOS Keychain, Windows Credential Manager).
- Window size and position are kept by the app itself.

### Layout

| Path | What |
|------|------|
| `crates/archivist-core` | all domain logic (no UI) |
| `crates/archivist-cli` | `archivist` command-line tool |
| `crates/archivist-render` | the PDF helper (PDFium): covers, reader pages, text |
| `app/` | Tauri 2 desktop app: React + TypeScript frontend, `src-tauri/` Rust shell |
| `presets/` | built-in library types |
| `docs/` | design, review, release notes, README images |

The screenshots in `docs/images` are taken from the demo libraries of `npm run dev`.

## License

Archivist is released under the [MIT License](LICENSE).

The installers also contain third-party components under their own licenses, among them
[PDFium](https://pdfium.googlesource.com/pdfium/) (BSD-3-Clause, with its notices shipped
in the app) and the UnRAR library used to read CBR comics (the
[UnRAR license](https://www.rarlab.com/license.htm), which allows using it to read RAR
archives but not to recreate RAR compression).
