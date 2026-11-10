# Library Desk

Library Desk is a local web app for cataloging and filing books. Each library has a root folder, a type, and its own `library.sqlite3`. The app remembers the roots you open. Books remain ordinary files inside each root.

## Run

Use Python 3.11 or later from the project directory.

**Windows (PowerShell)**

```powershell
py -3 -m venv .venv
.\.venv\Scripts\python.exe -m pip install -e ".[test]"
.\.venv\Scripts\python.exe -m library_desk
```

After setup you can double-click **Start Library Desk.cmd**.

**macOS or Linux**

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -e ".[test]"
.venv/bin/python -m library_desk
```

The app opens your browser at `http://127.0.0.1:8741`. Closing the server terminal stops the app. Use `--no-browser` to run without opening a tab or `--port` to choose another local port.

## Use a library

1. **Create a library** in an existing folder or **Open a library** that already contains a catalog. Comics and TTRPGs are starter presets. Choose Custom for a different type. The initial scan recognizes PDF, EPUB, CBZ, CBR, ZIP and MOBI documents. It catalogs the existing paths and carries forward a `read` folder’s reading status.
2. **Browse** and search editions by title or tag. An edition can have several files and one preferred copy. Click an edition to open a file, adjust its tags, or mark it as read.
3. **Add documents** from the Inbox screen, or place them directly into the library’s `Inbox` folder. Select a document to review its title and tags. An optional metadata sidecar can fill these in. Choose an existing edition to attach another format. For PDFs, **Compare** reports page counts and the largest embedded image on three sample pages. These samples support a human decision about scan quality.
4. **Preview filing** shows the destination and any proposed new tags. Confirm to move the document. An occupied destination requires another filename. Use **Move history** to undo a filing or resume an interrupted move.
5. **Rescan** after changing files outside the app. A unique same-filesystem rename can reconnect a missing file using its file identity, size, and modification time. Uncertain matches remain separate, and missing files are marked in the catalog.
6. **Settings** holds tag types and the filing rules. Folder levels are ordered tag type IDs. A trailing asterisk marks a required level. For a multi-valued tag, the first value supplies the folder. Rule changes apply to new filing previews.

A library catalog stores relative paths and travels with the books. Opening a moved root reconnects it to the desk. Local root shortcuts live in `~/.library-desk/roots.sqlite3`. Set `LIBRARY_DESK_HOME` to use a different local settings folder.

For Dropbox, use one computer to edit a library at a time. Let Dropbox finish syncing the closed catalog before opening it elsewhere. Catalog scans use file attributes. Opening a book, inspecting its PDF pages, or checking a supplied content fingerprint can download an online-only document.

## Metadata handoff

For `littlemonsters_vol1.pdf`, place `littlemonsters_vol1.pdf.metadata.json` beside it in the Inbox. A person or an external tagging tool can write the file. Ingestion runs locally and makes no model calls.

```json
{
  "schema_version": 1,
  "title": "Little Monsters",
  "volume": "1",
  "tags": [
    {"type": "publisher", "name": "Image Comics", "evidence": "Publisher credit on the copyright page"},
    {"type": "series", "name": "Little Monsters"}
  ]
}
```

Open **Settings → Open tag vocabulary** for the library’s tag type IDs and existing tag IDs. Use `{"type": "publisher", "id": "existing-tag-id"}` when a value already exists. Supply `name` to propose a value for review. Order multiple values of a type by preferred filing value first. Omit unknown values. A tool can include an optional `sha256` hex digest of the document. Library Desk checks it at import.

After filing, the catalog preserves the source sidecar in move history. Undo restores the document and its original metadata to the Inbox.

## Verify

With the project environment active, run:

```sh
python -m unittest discover -s tests -v
```

Tests use temporary libraries and cover rescans, tagging, uploads, attaching formats, PDF comparison, interrupted moves, collision checks, undo and the browser workflow.
