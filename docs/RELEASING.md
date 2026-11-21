# Releasing Archivist

Releases are built by GitHub Actions (`.github/workflows/release.yml`) when a tag `v*` is
pushed. The workflow builds on `macos-latest` (one universal app for Apple Silicon and
Intel) and `windows-latest`, and uploads the installers to a **draft** GitHub release.
Nothing is public until you publish the draft.

What a release contains:

| File | Platform |
|---|---|
| `Archivist_<version>_universal.dmg` | macOS 11 or newer |
| `Archivist_<version>_x64-setup.exe` (NSIS) | Windows; installs for the current user, no admin rights |
| `Archivist_<version>_x64_en-US.msi` | Windows; per-machine install (needs admin), for managed PCs |
| `latest.json`, `*.sig`, `Archivist.app.tar.gz` | Auto-update (only when update signing is set up) |

## Cutting a release

1. **Bump the version** in the three places that must agree (the workflow refuses to build
   when they don't):
   - `app/package.json` → `"version"` (also run `npm install` in `app/` so
     `package-lock.json` follows),
   - `Cargo.toml` → `[workspace.package] version` (all crates use it),
   - `app/src-tauri/tauri.conf.json` → keep `"version": "../package.json"`, which makes
     the app version follow `app/package.json`.
2. Commit, then tag and push:
   ```sh
   git tag v0.2.0
   git push origin v0.2.0
   ```
3. Wait for both jobs of the **Release** workflow to finish.
4. Open the draft release on GitHub, check the files, write the release notes, publish.
   Once published, `…/releases/latest/download/latest.json` points at it, and installed
   apps offer the update (they check quietly at most once a day).

A tag on a commit that fails CI still builds: run the CI checks first.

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

## Checking a build locally

```sh
cd app
npm ci
npm run tauri build                                   # this platform
npm run tauri build -- --target universal-apple-darwin  # macOS universal (both rust targets installed)
```

Local builds have no update key, so the updater stays off.
