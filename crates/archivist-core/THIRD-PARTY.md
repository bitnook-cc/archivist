# Third-party code with licence conditions

Most dependencies of `archivist-core` are MIT / Apache-2.0 (see `Cargo.lock`). These
need a note:

## unRAR (via the `unrar` / `unrar_sys` crates)

CBR comics are read with the official unRAR source by Alexander Roshal, compiled into
the app by `unrar_sys` (the Rust bindings themselves are MIT OR Apache-2.0). Archivist
only *reads* RAR archives: it lists entries and extracts a cover image and
`ComicInfo.xml`, never creates or modifies RAR files. The unRAR licence requires this
paragraph to be included:

> UnRAR source code may be used in any software to handle RAR archives without
> limitations free of charge, but cannot be used to develop RAR (WinRAR) compatible
> archiver and to re-create RAR compression algorithm, which is proprietary.
> Distribution of modified UnRAR source code in separate form or as a part of other
> software is permitted, provided that full text of this paragraph, starting from
> "UnRAR source code" words, is included in license, or in documentation if license is
> not available, and in source code comments of resulting package.

The full licence ships with the crate (`unrar_sys/vendor/unrar/license.txt`). The unRAR
licence is not an OSI licence: distributors of Archivist binaries must keep this notice.

## 7-Zip reading (`sevenz-rust2`, `lzma-rust2`, `ppmd-rust`, `bzip2` / `libbz2-rs-sys`)

Pure Rust. `sevenz-rust2` and `lzma-rust2`: Apache-2.0; `ppmd-rust`: CC0-1.0 OR MIT-0;
`bzip2`: MIT OR Apache-2.0; `libbz2-rs-sys`: the bzip2 licence (BSD-style, `bzip2-1.0.6`).
Archivist reads 7z archives only (no AES: encrypted archives are refused).

## PDFium (PDF page covers; shipped with the app)

The app bundles a prebuilt PDFium library — Chrome's PDF engine — from
<https://github.com/bblanchon/pdfium-binaries>, release `chromium/8125`, pinned by
SHA-256 in `scripts/fetch-pdfium.sh`. It is not linked into Archivist: the separate
`archivist-render` helper loads it at run time (through the `pdfium-render` crate,
MIT OR Apache-2.0) to draw the first page of a PDF.

- PDFium itself: BSD-3-Clause (`Copyright 2014 The PDFium Authors`).
- It is built with third-party code under their own permissive licences: FreeType
  (FTL), HarfBuzz, ICU, Little CMS, libjpeg-turbo (IJG + BSD), libpng, OpenJPEG
  (BSD-2), zlib, Abseil, Highway, simdutf, fast_float, dragonbox, llvm-libc, AGG 2.3.
- The packaging (build scripts) of pdfium-binaries: MIT (`Copyright 2014-2025 Benoit
  Blanchon`).

Every one of these licences asks for its notice to travel with the binary. The fetch
script copies the archive's `LICENSE` and `licenses/*.txt` next to the library, and
the bundles carry them: `pdfium\LICENSE` and `pdfium\licenses\` in the Windows install
folder, `Contents/Resources/pdfium/` in the macOS app. Keep them when changing the
packaging.

PDFium also draws the pages of the in-app reader (`archivist-render --serve`, same library,
same process isolation).

## foliate-js (the EPUB reader in the app)

The app's EPUB reader is foliate-js by John Factotum, <https://github.com/johnfactotum/foliate-js>,
npm package `foliate-js` **1.0.1** (pinned exactly in `app/package.json`), MIT licence
(`Copyright (c) 2022 John Factotum`). It is bundled into the app's JavaScript with the parts it
loads: `vendor/zip.js` (zip.js by Gildas Lormeau, BSD-3-Clause) and `vendor/fflate.js` (MIT), and
its dependency `construct-style-sheets-polyfill` (MIT). The MIT and BSD notices travel with the
app's licence notices; keep them when changing the packaging. Updating it: pin the new version,
check `view.js` / `paginator.js` still use the `transformTarget` `data` hook and the
`external-link` event the reader relies on (`app/src/screens/reader/EpubReader.tsx`).

## Online look-ups

Metron (<https://metron.cloud>) and ComicVine (<https://comicvine.gamespot.com>) are
services, not code. ComicVine's API terms allow non-commercial use with attribution:
answers are labelled with their source in review (`provider:comicvine`), and the app
should credit ComicVine wherever it shows them.
