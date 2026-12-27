# Releasing Archivist

Releases are only made from `main`. GitHub Actions (`.github/workflows/release.yml`) runs
on every merge (push) to `main`: if the app version has no `v<version>` tag and no release
(a draft included) yet, it runs the tests and lint (cargo fmt, clippy and test, npm test and
lint, on `windows-latest`) and then builds on `macos-latest` (one universal app for Apple Silicon and Intel) and `windows-latest`,
and uploads the installers to a **draft** GitHub release tagged `v<version>` on that
commit. Merges that don't change the version release nothing, and neither do later merges
while that version's draft exists: a draft is never rebuilt from another commit. Runs never
overlap (one waits for the other). The workflow's actions are pinned by commit. Nothing is
public until you publish the draft.

**macOS is off for now:** its jobs are commented out in `ci.yml` and `release.yml`, because
GitHub often has no macOS runner free. Until both are turned back on, CI checks Windows only
and a release has no `.dmg`.

What a release contains:

| File | Platform |
|---|---|
| `Archivist_<version>_universal.dmg` | macOS 11 or newer |
| `Archivist_<version>_x64-setup.exe` (NSIS) | Windows; installs for the current user, no admin rights |
| `Archivist_<version>_x64_en-US.msi` | Windows; per-machine install (needs admin), for managed PCs |
| `latest.json`, `*.sig`, `Archivist.app.tar.gz` | Auto-update (only when update signing is set up) |
| `SHA256SUMS.txt` | The SHA-256 of every file above (`scripts/release-checksums.sh`, run after both builds; it can also be run by hand on an existing release) |

Each installer includes the PDF page renderer (the `archivist-render` helper and the
PDFium library; see [PDF page covers](#pdf-page-covers-pdfium)). The same helper draws the
pages of the in-app PDF reader (`--serve`); without it, PDFs open in the system's PDF app.

## Cutting a release

1. **Bump the version** in the three places that must agree (the workflow refuses to build
   when they don't):
   - `app/package.json` → `"version"` (also run `npm install` in `app/` so
     `package-lock.json` follows),
   - `Cargo.toml` → `[workspace.package] version` (all crates use it),
   - `app/src-tauri/tauri.conf.json` → keep `"version": "../package.json"`, which makes
     the app version follow `app/package.json`.
2. Commit the version bump on your branch and **run CI on it**. CI only runs when started
   by hand: Actions › CI › *Run workflow* (pick the branch), or
   ```sh
   gh workflow run ci.yml --ref <branch>
   gh run watch          # follow it
   ```
3. When CI is green, merge the branch into `main` (via a pull request). Don't create the
   tag yourself: the workflow tags the merge commit `v<version>` when it creates the draft
   release.
4. Wait for both build jobs of the **Release** workflow to finish.
5. Open the draft release on GitHub, check the files, write the release notes, publish.
   Once published, `…/releases/latest/download/latest.json` points at it, and installed
   apps offer the update (they check quietly at most once a day).

Nothing runs CI automatically (Actions minutes are limited): run CI on the branch before
every merge into `main`. The release workflow runs the same tests and lint itself before it
builds, on one platform. If the tests or a build fail, fix it on a branch, run CI, delete the
draft release of that version if one was made, and merge again; nothing is released until
the draft is published.

## Secrets

All are optional. Without any, the workflow builds working but **unsigned** installers
with **no auto-update**. Set them under *Settings → Secrets and variables → Actions*.

### Auto-update

The app checks `https://github.com/bitnook-cc/archivist/releases/latest/download/latest.json`.
Updates are signed with a key pair that is *not* the code-signing certificate. Never
commit the private key; the repository's `tauri.conf.json` keeps `plugins.updater.pubkey`
empty, and an app built without a public key never checks for updates.

Create the key once, on your own computer:

```sh
cd app
npx tauri signer generate -w ~/.tauri/archivist.key
```

| Secret | Value |
|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | Contents of `~/.tauri/archivist.key` |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Its password (empty if none) |
| `TAURI_UPDATER_PUBKEY` | Contents of `~/.tauri/archivist.key.pub` (written into the app at build time) |

Keep the private key and its password somewhere safe (a password manager): if it is lost,
installed apps can no longer be updated automatically, and users must download the next
version by hand.

Windows updates use the NSIS installer in passive mode (a small progress window, no
questions). On macOS the app replaces itself and restarts.

### macOS signing and notarization

Without these the app is unsigned: macOS says it "can't be opened" and users must allow it
under *System Settings → Privacy & Security*.

| Secret | Value |
|---|---|
| `APPLE_CERTIFICATE` | A "Developer ID Application" certificate exported as `.p12`, base64-encoded (`base64 -i cert.p12 \| pbcopy`) |
| `APPLE_CERTIFICATE_PASSWORD` | The password of that `.p12` |
| `APPLE_SIGNING_IDENTITY` | e.g. `Developer ID Application: Your Name (TEAMID)` |
| `APPLE_ID` | Apple ID email used for notarization |
| `APPLE_PASSWORD` | An app-specific password for that Apple ID (appleid.apple.com) |
| `APPLE_TEAM_ID` | The 10-character team id |

With the certificate but without the three notarization secrets the app is signed but not
notarized (the workflow warns).

### Windows signing

Not set up. Unsigned installers work, but SmartScreen warns ("Windows protected your
PC" → *More info* → *Run anyway*) until the download has a reputation. To sign, add a
`bundle.windows.signCommand` (e.g. Azure Trusted Signing) or `certificateThumbprint` to
the release config in the workflow; see the Tauri docs on Windows code signing.

## PDF page covers (PDFium)

Installers carry two extra pieces for drawing PDF covers (design §3 "Rendering", §10):
the `archivist-render` helper (a Tauri sidecar) and the PDFium library with its
licences. The workflow prepares both before `tauri build`:

1. `scripts/fetch-pdfium.sh <target>` downloads the pinned PDFium build
   (`bblanchon/pdfium-binaries`, release `chromium/8125`), checks its SHA-256 and puts it
   in `app/src-tauri/resources/pdfium/` — `mac-univ` on macOS (one universal dylib),
   `win-x64` on Windows.
2. `scripts/build-render-helper.sh <triple>` builds the helper into
   `app/src-tauri/binaries/archivist-render-<triple>[.exe]` (`universal-apple-darwin`:
   both Apple targets, joined with `lipo`, plus each one under its own triple: Tauri
   builds the app once per architecture and each build looks for its own sidecar).
3. The helper is run once with `--probe` against the library (fails the job if they
   don't fit together).
4. `tauri build` gets `--config src-tauri/tauri.render.macos.json` (or
   `tauri.render.windows.json`), which adds the sidecar and the library to the bundle.

Neither file is committed (both folders are gitignored). Pinned archives:

| Archive (`chromium/8125`) | SHA-256 |
|---|---|
| `pdfium-win-x64.tgz` | `9a964261760cff52570aabf038ab346d3a5034dd8b30d0d5fe8861235d356b8b` |
| `pdfium-mac-univ.tgz` | `0cf06803b9a4acc489fc967a1b05990622ca1cf41fa027ff9cc89eeab9b19279` |
| `pdfium-mac-arm64.tgz` | `4939bd935ac83ddc09a3a4f038bc43a19cea1660316a3667f26cb07a070e139d` |
| `pdfium-mac-x64.tgz` | `8a5193535b80c7215d8932f6647ae5097465b6dba2811602c21e120c2af112b0` |
| `pdfium-linux-x64.tgz` (dev only) | `e1c3ce6e270cb5e0c20816b379ad9f2c1309972697c505f508de92bf5e7d6659` |
| `pdfium-linux-arm64.tgz` (dev only) | `8b8818f2ec57d1b213d952ca6d7f0ffeca9d0110487d0e20ad83ba918bc92efa` |

**Updating PDFium.** Pick a newer `chromium/NNNN` release for which `pdfium-render` has
a `pdfium_NNNN` feature; set it in `crates/archivist-render/Cargo.toml`, change
`RELEASE` and every hash in `scripts/fetch-pdfium.sh` (`gh api
repos/bblanchon/pdfium-binaries/releases/tags/chromium/NNNN --jq '.assets[] |
"\(.name) \(.digest)"'`), update this table and `crates/archivist-core/THIRD-PARTY.md`,
and bump `THUMB_VERSION` (`crates/archivist-core/src/thumbs/mod.rs`) so PDFs without a
cover are tried again.

An app built without these pieces still works: PDF covers then come from embedded
images only.

## Uninstalling and app data

Search inside files keeps a search index per library on each computer
(`docs/indexing.md` §4.5): `%LOCALAPPDATA%\Archivist\indexes\` and the per-computer switch
file `%LOCALAPPDATA%\Archivist\indexing.json` on Windows, `~/Library/Caches/Archivist/`
on macOS. Indexes can be rebuilt, so they go with the app:

- **NSIS installer** (Windows, per user): `app/src-tauri/windows/hooks.nsh` is Tauri's
  `NSIS_HOOK_POSTUNINSTALL` (`bundle.windows.nsis.installerHooks`). On every real uninstall
  it deletes the `indexes` folder and `indexing.json`. It does nothing during an update: the
  updater runs the old uninstaller with `/UPDATE`, which sets Tauri's `$UpdateMode`. When the
  user ticks the uninstaller's **Delete the application data**, Tauri removes its own
  folders (`%APPDATA%\cc.bitnook.archivist` and `%LOCALAPPDATA%\cc.bitnook.archivist`:
  window size, webview data) and the hook also removes `%APPDATA%\Archivist` (recent
  libraries, look-up approvals) and `%LOCALAPPDATA%\Archivist` (this installation's machine
  id). Without the tick those stay for a reinstall. Libraries and their `.archivist` folders
  are never touched. Look-up keys live in Windows Credential Manager and stay either way.
- **MSI** (per machine, admin): has no such hook. Uninstalling it leaves every user's
  indexes in place. Each user can delete them in Settings › Search inside files (or with
  `archivist index --delete-all`), and the app deletes indexes of libraries not opened for
  90 days anyway. A WiX custom action could remove the indexes of the user who runs the
  uninstall only; it is not built.
- **macOS**: an app is removed by moving it to the Bin, with no step to hook. The app cleans
  up after itself instead: Settings › Search inside files deletes indexes (one or all),
  turning indexing off offers to delete, forgetting a library from Recent offers to delete
  its index, and indexes of libraries not opened for 90 days are deleted when the app
  starts. macOS may also clear the caches folder; indexes are then rebuilt.

To check that the hook compiles without building an installer, include it in a small script
that declares `Var UpdateMode` and `Var DeleteAppDataCheckboxState`, inserts the macro in an
`Uninstall` section, and run `makensis` from `%LOCALAPPDATA%\tauri\NSIS\Bin` on it (Tauri
downloads NSIS there on the first `tauri build`). `npm run tauri build -- --bundles nsis`
builds the real installer.

## Checking a build locally

From the repository root, in a POSIX shell (Git Bash on Windows):

```sh
bash scripts/fetch-pdfium.sh                 # this machine's PDFium (mac-univ for a universal build)
bash scripts/build-render-helper.sh          # or: universal-apple-darwin
cd app
npm ci
npm run tauri build -- --config src-tauri/tauri.render.windows.json   # Windows
npm run tauri build -- --config src-tauri/tauri.render.macos.json     # macOS, this arch
npm run tauri build -- --target universal-apple-darwin --config src-tauri/tauri.render.macos.json
```

`npm run tauri build` without `--config` builds an app without the PDF renderer.
To try the renderer without bundling, on the command line:

```sh
archivist thumbs <library> --render-helper target/release/archivist-render \
  --pdfium app/src-tauri/resources/pdfium/pdfium.dll    # libpdfium.dylib on macOS
```

or set `ARCHIVIST_RENDER_HELPER` / `ARCHIVIST_PDFIUM` (the app honours them too). With
`ARCHIVIST_PDFIUM` set, `cargo test --workspace` also runs the real-PDFium tests.

Local builds have no update key, so the updater stays off.
