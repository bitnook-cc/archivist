//! Comic archives of any container: CBZ (ZIP), CBR (RAR 4 / RAR 5) and CB7 (7-Zip).
//!
//! The container is sniffed from the file's first bytes, never taken from the
//! extension: a `.cbr` that is really a ZIP is read as a ZIP. ZIPs go through
//! [`super::open_zip`] (with its directory limits); RAR is read through the `unrar`
//! crate (bindings to the official unRAR source, extraction only), 7z through the
//! pure-Rust `sevenz-rust2`, both only inside the archive helper process
//! ([`super::unpack`]): a hostile header can end that process, never the app. Entries
//! are read into memory, one at a time:
//!
//! - at most [`super::MAX_ZIP_ENTRIES`] entries are listed;
//! - an entry larger than the caller's `max` is not read, and its bytes are taken from
//!   the caller's [`ByteBudget`] before they are read;
//! - in a solid archive an entry can only be reached by decompressing the ones before
//!   it: at most [`MAX_SOLID_BYTES`] of them are decompressed (and discarded), otherwise
//!   the entry is refused;
//! - encrypted entries (and archives with encrypted headers) are refused;
//! - 7z start headers that point past the end of the file or announce a header larger
//!   than [`super::MAX_ZIP_DIRECTORY`] are refused before the 7z reader allocates it.
//!
//! Every problem is a [`ReadError::Bad`] (the content), except opening the file.

use super::{ByteBudget, Permit, ReadError, MAX_ZIP_ENTRIES};
use std::{fs::File, io::Read, path::Path};

/// Most bytes of other entries decompressed (and thrown away) to reach one entry of a
/// solid archive.
pub(crate) const MAX_SOLID_BYTES: u64 = 256 * 1024 * 1024;

/// The real container of an archive, from its magic bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Container {
    Zip,
    /// RAR 4 (`Rar!\x1a\x07\x00`) or RAR 5 (`Rar!\x1a\x07\x01\x00`).
    Rar,
    SevenZ,
}

const ZIP_MAGIC: &[u8] = b"PK\x03\x04";
/// An empty ZIP (only an end record).
const ZIP_EMPTY_MAGIC: &[u8] = b"PK\x05\x06";
const RAR4_MAGIC: &[u8] = b"Rar!\x1a\x07\x00";
const RAR5_MAGIC: &[u8] = b"Rar!\x1a\x07\x01\x00";
const SEVEN_Z_MAGIC: &[u8] = b"7z\xbc\xaf\x27\x1c";

/// The container whose magic bytes `head` starts with.
pub(crate) fn container_of(head: &[u8]) -> Option<Container> {
    if head.starts_with(ZIP_MAGIC) || head.starts_with(ZIP_EMPTY_MAGIC) {
        Some(Container::Zip)
    } else if head.starts_with(RAR4_MAGIC) || head.starts_with(RAR5_MAGIC) {
        Some(Container::Rar)
    } else if head.starts_with(SEVEN_Z_MAGIC) {
        Some(Container::SevenZ)
    } else {
        None
    }
}

/// The container of the file at `path` (`None`: not an archive we read).
pub(crate) fn sniff(path: &Path) -> Result<Option<Container>, ReadError> {
    let mut head = [0u8; 8];
    let mut file = File::open(path)?;
    let mut filled = 0;
    while filled < head.len() {
        match file.read(&mut head[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(container_of(&head[..filled]))
}

/// One file in an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// `/`-separated.
    pub name: String,
    /// Uncompressed size, as the archive states it.
    pub size: u64,
}

/// The files (not folders) of the archive at `path`. RAR and 7z are listed by the
/// archive helper process ([`super::unpack`]).
pub(crate) fn list(path: &Path, container: Container) -> Result<Vec<Entry>, ReadError> {
    match container {
        Container::Zip => {
            let mut archive = super::open_zip(path)?;
            let mut out = Vec::with_capacity(archive.len());
            for i in 0..archive.len() {
                let entry = archive.by_index_raw(i)?;
                if !entry.is_dir() {
                    out.push(Entry {
                        name: entry.name().replace('\\', "/"),
                        size: entry.size(),
                    });
                }
            }
            Ok(out)
        }
        container => super::unpack::list(path, container),
    }
}

/// The index of the ZIP entry listed as `name`: [`list`] shows names with `/`, while
/// the archive may store them with `\` (written on Windows).
fn zip_index(archive: &zip::ZipArchive<File>, name: &str) -> Option<usize> {
    if let Some(index) = archive.index_for_name(name) {
        return Some(index);
    }
    archive
        .file_names()
        .find(|raw| raw.contains('\\') && raw.replace('\\', "/") == name)
        .and_then(|raw| archive.index_for_name(raw))
}

/// The bytes of entry `name` (at most `max`), with the share of `budget` they take
/// (held by the caller until the bytes are used). RAR and 7z are read by the archive
/// helper process ([`super::unpack`]).
pub(crate) fn read<'b>(
    path: &Path,
    container: Container,
    name: &str,
    max: u64,
    budget: Option<&'b ByteBudget>,
) -> Result<(Vec<u8>, Option<Permit<'b>>), ReadError> {
    match container {
        Container::Zip => {
            let mut archive = super::open_zip(path)?;
            let index = zip_index(&archive, name)
                .ok_or_else(|| ReadError::Bad(format!("{name} is not in the archive")))?;
            let entry = archive.by_index(index)?;
            if entry.size() > max {
                return Err(too_large(name, max));
            }
            let permit = budget.map(|b| b.acquire(entry.size()));
            let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
            entry.take(max).read_to_end(&mut bytes)?;
            Ok((bytes, permit))
        }
        container => super::unpack::read(path, container, name, max, budget),
    }
}

/// Whether reaching an entry means decompressing the entries before it (a solid RAR,
/// or a 7z with several files in one block). Such archives are read in runs
/// ([`read_run`]).
pub(crate) fn is_solid(path: &Path, container: Container) -> Result<bool, ReadError> {
    match container {
        Container::Zip => Ok(false),
        container => super::unpack::is_solid(path, container),
    }
}

/// Several entries decoded in one pass, in archive order: what a reader wants when it
/// pages forward through a solid archive (one pass instead of one per page). Entries
/// named in `wanted` are kept (each at most `max`, larger ones left out) until `keep`
/// bytes are held (at least one entry is kept); the others are decompressed and
/// dropped, at most [`MAX_SOLID_BYTES`] of them. The bytes being decoded are taken
/// from `budget` while this runs.
pub(crate) fn read_run(
    path: &Path,
    container: Container,
    wanted: &[&str],
    max: u64,
    keep: u64,
    budget: Option<&ByteBudget>,
) -> Result<Vec<(String, Vec<u8>)>, ReadError> {
    let _permit = budget.map(|b| b.acquire(keep));
    match container {
        Container::Zip => {
            let mut out = Vec::new();
            let mut held = 0u64;
            for name in wanted {
                if !out.is_empty() && held >= keep {
                    break;
                }
                match read(path, container, name, max, None) {
                    Ok((bytes, _)) => {
                        held += bytes.len() as u64;
                        out.push(((*name).to_owned(), bytes));
                    }
                    Err(ReadError::Io(e)) => return Err(ReadError::Io(e)),
                    Err(_) => {}
                }
            }
            Ok(out)
        }
        container => super::unpack::read_run(path, container, wanted, max, keep),
    }
}

/// RAR and 7z parsed in *this* process: what the archive helper runs
/// ([`super::unpack`]), never the app itself (unRAR and the 7z reader allocate what a
/// hostile header asks for, and a failed allocation aborts the process).
pub(crate) mod local {
    use super::{rar, sevenz, Container, Entry, MAX_SOLID_BYTES};
    use crate::extract::ReadError;
    use std::path::Path;

    fn zip_here() -> ReadError {
        ReadError::Bad("ZIP archives are read in the app, not by the archive helper".into())
    }

    pub(crate) fn list(path: &Path, container: Container) -> Result<Vec<Entry>, ReadError> {
        match container {
            Container::Rar => rar::list(path),
            Container::SevenZ => sevenz::list(path),
            Container::Zip => Err(zip_here()),
        }
    }

    pub(crate) fn read(
        path: &Path,
        container: Container,
        name: &str,
        max: u64,
    ) -> Result<Vec<u8>, ReadError> {
        let read = match container {
            Container::Rar => rar::read(path, name, max, None, MAX_SOLID_BYTES),
            Container::SevenZ => sevenz::read(path, name, max, None, MAX_SOLID_BYTES),
            Container::Zip => Err(zip_here()),
        };
        read.map(|(bytes, _)| bytes)
    }

    pub(crate) fn is_solid(path: &Path, container: Container) -> Result<bool, ReadError> {
        match container {
            Container::Rar => rar::is_solid(path),
            Container::SevenZ => sevenz::is_solid(path),
            Container::Zip => Ok(false),
        }
    }

    pub(crate) fn read_run(
        path: &Path,
        container: Container,
        wanted: &[&str],
        max: u64,
        keep: u64,
    ) -> Result<Vec<(String, Vec<u8>)>, ReadError> {
        match container {
            Container::Rar => rar::read_run(path, wanted, max, keep, MAX_SOLID_BYTES),
            Container::SevenZ => sevenz::read_run(path, wanted, max, keep, MAX_SOLID_BYTES),
            Container::Zip => Err(zip_here()),
        }
    }
}

fn too_large(name: &str, max: u64) -> ReadError {
    ReadError::Bad(format!("{name} is larger than {max} bytes"))
}

fn too_many() -> ReadError {
    ReadError::Bad(format!("archive lists more than {MAX_ZIP_ENTRIES} entries"))
}

fn too_deep(name: &str, cap: u64) -> ReadError {
    ReadError::Bad(format!(
        "solid archive: {name} comes after more than {} MB of other files",
        cap.div_ceil(1024 * 1024)
    ))
}

mod rar {
    use super::{too_deep, too_large, too_many, Entry};
    use crate::extract::{ByteBudget, Permit, ReadError, MAX_ZIP_ENTRIES};
    use std::path::Path;

    fn bad(e: unrar::error::UnrarError) -> ReadError {
        ReadError::Bad(format!("RAR: {e}"))
    }

    fn name_of(header: &unrar::FileHeader) -> String {
        header.filename.to_string_lossy().replace('\\', "/")
    }

    fn open_for_processing(
        path: &Path,
    ) -> Result<unrar::OpenArchive<unrar::Process, unrar::CursorBeforeHeader>, ReadError> {
        let archive = unrar::Archive::new(path)
            .open_for_processing()
            .map_err(bad)?;
        if archive.has_encrypted_headers() {
            return Err(ReadError::Bad("RAR: the archive is encrypted".into()));
        }
        if archive.is_locked() {
            tracing::debug!(path = %path.display(), "locked RAR archive");
        }
        Ok(archive)
    }

    pub(super) fn list(path: &Path) -> Result<Vec<Entry>, ReadError> {
        let archive = unrar::Archive::new(path).open_for_listing().map_err(bad)?;
        if archive.has_encrypted_headers() {
            return Err(ReadError::Bad("RAR: the archive is encrypted".into()));
        }
        let mut out = Vec::new();
        for (n, header) in archive.enumerate() {
            if n as u64 >= MAX_ZIP_ENTRIES {
                return Err(too_many());
            }
            let header = header.map_err(bad)?;
            if header.is_file() && !header.is_encrypted() {
                out.push(Entry {
                    name: name_of(&header),
                    size: header.unpacked_size,
                });
            }
        }
        Ok(out)
    }

    pub(super) fn read<'b>(
        path: &Path,
        name: &str,
        max: u64,
        budget: Option<&'b ByteBudget>,
        solid_cap: u64,
    ) -> Result<(Vec<u8>, Option<Permit<'b>>), ReadError> {
        let mut archive = open_for_processing(path)?;
        let solid = archive.is_solid();
        let mut before = 0u64;
        for _ in 0..MAX_ZIP_ENTRIES {
            let Some(at) = archive.read_header().map_err(bad)? else {
                return Err(ReadError::Bad(format!("{name} is not in the archive")));
            };
            let entry = at.entry();
            if entry.is_file() && name_of(entry) == name {
                if entry.is_encrypted() {
                    return Err(ReadError::Bad(format!("{name} is encrypted")));
                }
                if entry.is_split() {
                    return Err(ReadError::Bad(format!(
                        "{name} continues in another volume of a multi-part archive"
                    )));
                }
                let size = entry.unpacked_size;
                if size > max {
                    return Err(too_large(name, max));
                }
                let permit = budget.map(|b| b.acquire(size));
                let (bytes, _) = at.read().map_err(bad)?;
                if bytes.len() as u64 > max {
                    return Err(too_large(name, max));
                }
                return Ok((bytes, permit));
            }
            if solid {
                // Skipping decompresses this entry (and keeps nothing).
                before = before.saturating_add(entry.unpacked_size);
                if before > solid_cap {
                    return Err(too_deep(name, solid_cap));
                }
            }
            archive = at.skip().map_err(bad)?;
        }
        Err(too_many())
    }

    pub(super) fn is_solid(path: &Path) -> Result<bool, ReadError> {
        Ok(open_for_processing(path)?.is_solid())
    }

    pub(super) fn read_run(
        path: &Path,
        wanted: &[&str],
        max: u64,
        keep: u64,
        solid_cap: u64,
    ) -> Result<Vec<(String, Vec<u8>)>, ReadError> {
        let wanted: std::collections::HashSet<&str> = wanted.iter().copied().collect();
        let mut archive = open_for_processing(path)?;
        let solid = archive.is_solid();
        let (mut out, mut held, mut skipped) = (Vec::new(), 0u64, 0u64);
        for _ in 0..MAX_ZIP_ENTRIES {
            if out.len() == wanted.len() || (!out.is_empty() && held >= keep) {
                return Ok(out);
            }
            let Some(at) = archive.read_header().map_err(bad)? else {
                return Ok(out);
            };
            let entry = at.entry();
            let name = name_of(entry);
            let usable = entry.is_file()
                && !entry.is_encrypted()
                && !entry.is_split()
                && entry.unpacked_size <= max;
            if usable && wanted.contains(name.as_str()) {
                let (bytes, next) = at.read().map_err(bad)?;
                if bytes.len() as u64 <= max {
                    held += bytes.len() as u64;
                    out.push((name, bytes));
                }
                archive = next;
                continue;
            }
            if solid {
                skipped = skipped.saturating_add(entry.unpacked_size);
                if skipped > solid_cap {
                    return if out.is_empty() {
                        Err(too_deep(&name, solid_cap))
                    } else {
                        Ok(out)
                    };
                }
            }
            archive = at.skip().map_err(bad)?;
        }
        Err(too_many())
    }
}

mod sevenz {
    use super::{too_deep, too_large, too_many, Entry};
    use crate::extract::{ByteBudget, Permit, ReadError, MAX_ZIP_DIRECTORY, MAX_ZIP_ENTRIES};
    use sevenz_rust2::{Archive, BlockDecoder, Password};
    use std::{
        fs::File,
        io::{Read, Seek, SeekFrom},
        path::Path,
    };

    fn bad(e: sevenz_rust2::Error) -> ReadError {
        ReadError::Bad(format!("7z: {e}"))
    }

    /// Check the start header before the 7z reader allocates the header it names: the
    /// header must lie inside the file and be at most [`MAX_ZIP_DIRECTORY`] bytes.
    fn check_start_header(file: &mut File) -> Result<(), ReadError> {
        let len = file.seek(SeekFrom::End(0))?;
        file.seek(SeekFrom::Start(0))?;
        let mut head = [0u8; 32];
        if file.read_exact(&mut head).is_err() {
            return Err(ReadError::Bad("7z: truncated start header".into()));
        }
        let u64_at = |i: usize| u64::from_le_bytes(head[i..i + 8].try_into().unwrap_or([0; 8]));
        let (offset, size) = (u64_at(12), u64_at(20));
        // A damaged start header (all zero) makes the reader search for the header
        // itself; that search is bounded by the file.
        if size > MAX_ZIP_DIRECTORY {
            return Err(ReadError::Bad(format!(
                "7z: header is {size} bytes (more than {MAX_ZIP_DIRECTORY})"
            )));
        }
        let end = 32u64.saturating_add(offset).saturating_add(size);
        if end > len {
            return Err(ReadError::Bad(
                "7z: header lies past the end of the file".into(),
            ));
        }
        file.seek(SeekFrom::Start(0))?;
        Ok(())
    }

    fn open(path: &Path) -> Result<(File, Archive), ReadError> {
        let mut file = File::open(path)?;
        check_start_header(&mut file)?;
        let archive = Archive::read(&mut file, &Password::empty()).map_err(bad)?;
        if archive.files.len() as u64 > MAX_ZIP_ENTRIES {
            return Err(too_many());
        }
        Ok((file, archive))
    }

    fn name_of(entry: &sevenz_rust2::ArchiveEntry) -> String {
        entry.name().replace('\\', "/")
    }

    pub(super) fn list(path: &Path) -> Result<Vec<Entry>, ReadError> {
        let (_, archive) = open(path)?;
        Ok(archive
            .files
            .iter()
            .filter(|f| !f.is_directory() && !f.is_anti_item())
            .map(|f| Entry {
                name: name_of(f),
                size: f.size(),
            })
            .collect())
    }

    pub(super) fn read<'b>(
        path: &Path,
        name: &str,
        max: u64,
        budget: Option<&'b ByteBudget>,
        solid_cap: u64,
    ) -> Result<(Vec<u8>, Option<Permit<'b>>), ReadError> {
        let (mut file, archive) = open(path)?;
        let Some(index) = archive
            .files
            .iter()
            .position(|f| !f.is_directory() && name_of(f) == name)
        else {
            return Err(ReadError::Bad(format!("{name} is not in the archive")));
        };
        let target = &archive.files[index];
        if target.size() > max {
            return Err(too_large(name, max));
        }
        let Some(Some(block)) = archive.stream_map.file_block_index.get(index).copied() else {
            return Ok((Vec::new(), None)); // an empty file
        };
        let first = archive
            .stream_map
            .block_first_file_index
            .get(block)
            .copied()
            .unwrap_or(index)
            .min(index);
        let before: u64 = archive.files[first..index]
            .iter()
            .map(|f| f.size())
            .fold(0, u64::saturating_add);
        if before > solid_cap {
            return Err(too_deep(name, solid_cap));
        }
        let permit = budget.map(|b| b.acquire(target.size()));
        let password = Password::empty();
        let mut found: Option<Vec<u8>> = None;
        let mut skipped = 0u64;
        BlockDecoder::new(1, block, &archive, &password, &mut file)
            .for_each_entries(&mut |entry, reader| {
                if std::ptr::eq(entry, target) {
                    let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
                    reader.take(max + 1).read_to_end(&mut bytes)?;
                    found = Some(bytes);
                    return Ok(false);
                }
                // Earlier entries of a solid block: decompressed and dropped.
                let left = solid_cap.saturating_sub(skipped);
                let n = std::io::copy(&mut reader.take(left + 1), &mut std::io::sink())?;
                skipped += n;
                Ok(skipped <= solid_cap)
            })
            .map_err(bad)?;
        match found {
            Some(bytes) if bytes.len() as u64 > max => Err(too_large(name, max)),
            Some(bytes) => Ok((bytes, permit)),
            None if skipped > solid_cap => Err(too_deep(name, solid_cap)),
            None => Err(ReadError::Bad(format!("{name} could not be decoded"))),
        }
    }

    pub(super) fn is_solid(path: &Path) -> Result<bool, ReadError> {
        let (_, archive) = open(path)?;
        let mut per_block = std::collections::HashMap::new();
        for block in archive.stream_map.file_block_index.iter().flatten() {
            *per_block.entry(*block).or_insert(0usize) += 1;
        }
        Ok(per_block.values().any(|&n| n > 1))
    }

    pub(super) fn read_run(
        path: &Path,
        wanted: &[&str],
        max: u64,
        keep: u64,
        solid_cap: u64,
    ) -> Result<Vec<(String, Vec<u8>)>, ReadError> {
        let (mut file, archive) = open(path)?;
        let wanted: std::collections::HashSet<&str> = wanted.iter().copied().collect();
        // Blocks holding wanted entries, in archive order.
        let mut blocks: Vec<usize> = Vec::new();
        for (index, f) in archive.files.iter().enumerate() {
            if f.is_directory() || !wanted.contains(name_of(f).as_str()) {
                continue;
            }
            if let Some(Some(block)) = archive.stream_map.file_block_index.get(index) {
                if !blocks.contains(block) {
                    blocks.push(*block);
                }
            }
        }
        let password = Password::empty();
        let (mut out, mut held, mut skipped) = (Vec::new(), 0u64, 0u64);
        for block in blocks {
            if !out.is_empty() && held >= keep {
                break;
            }
            let mut too_deep_here = false;
            BlockDecoder::new(1, block, &archive, &password, &mut file)
                .for_each_entries(&mut |entry, reader| {
                    if !out.is_empty() && held >= keep {
                        return Ok(false);
                    }
                    let name = name_of(entry);
                    if wanted.contains(name.as_str()) && entry.size() <= max {
                        let mut bytes =
                            Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
                        reader.take(max + 1).read_to_end(&mut bytes)?;
                        if bytes.len() as u64 <= max {
                            held += bytes.len() as u64;
                            out.push((name, bytes));
                        }
                        return Ok(true);
                    }
                    let left = solid_cap.saturating_sub(skipped);
                    let n = std::io::copy(&mut reader.take(left + 1), &mut std::io::sink())?;
                    skipped += n;
                    too_deep_here = skipped > solid_cap;
                    Ok(!too_deep_here)
                })
                .map_err(bad)?;
            if too_deep_here {
                break;
            }
        }
        if out.is_empty() && skipped > solid_cap {
            return Err(too_deep(
                wanted.iter().next().copied().unwrap_or("page"),
                solid_cap,
            ));
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    //! Tiny RAR 4 and RAR 5 archives with *stored* (uncompressed) entries, built byte by
    //! byte (the RAR tool that would make them cannot be shipped), and 7z archives
    //! written with sevenz-rust2.

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = flate2::Crc::new();
        crc.update(bytes);
        crc.sum()
    }

    /// Options of a RAR fixture.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct RarOptions {
        /// Mark the archive (and its entries after the first) solid.
        pub solid: bool,
        /// Mark these entries (by index) as encrypted (their data stays plain).
        pub encrypted: &'static [usize],
    }

    /// A RAR 4 archive of stored files.
    pub fn rar4(entries: &[(&str, &[u8])], options: RarOptions) -> Vec<u8> {
        let mut out = b"Rar!\x1a\x07\x00".to_vec();
        // Main header: type 0x73, flags (0x0008 = solid), size 13, 6 reserved bytes.
        let mut main = vec![0x73];
        main.extend(u16::to_le_bytes(if options.solid { 0x0008 } else { 0 }));
        main.extend(13u16.to_le_bytes());
        main.extend([0u8; 6]);
        out.extend((crc32(&main) as u16).to_le_bytes());
        out.extend(main);
        for (i, (name, data)) in entries.iter().enumerate() {
            let mut flags: u16 = 0x8000; // long block: a data area follows
            if options.encrypted.contains(&i) {
                flags |= 0x0004;
            }
            if options.solid && i > 0 {
                flags |= 0x0010;
            }
            let name = name.replace('/', "\\");
            let size = u32::try_from(data.len()).unwrap();
            let mut head = vec![0x74];
            head.extend(flags.to_le_bytes());
            head.extend(u16::try_from(32 + name.len()).unwrap().to_le_bytes());
            head.extend(size.to_le_bytes()); // packed
            head.extend(size.to_le_bytes()); // unpacked
            head.push(2); // Windows
            head.extend(crc32(data).to_le_bytes());
            head.extend(0x5021_0000u32.to_le_bytes()); // 2020-01-01 00:00 (DOS time)
            head.push(20); // version 2.0 needed
            head.push(0x30); // stored
            head.extend(u16::try_from(name.len()).unwrap().to_le_bytes());
            head.extend(0x20u32.to_le_bytes()); // "archive" attribute
            head.extend(name.as_bytes());
            out.extend((crc32(&head) as u16).to_le_bytes());
            out.extend(head);
            out.extend(*data);
        }
        out.extend([0xC4, 0x3D, 0x7B, 0x00, 0x40, 0x07, 0x00]); // end of archive
        out
    }

    fn vint(mut n: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (n & 0x7F) as u8;
            n >>= 7;
            if n == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    /// One RAR 5 block: CRC32, size, then `body` (type, flags, …).
    fn block5(body: &[u8], out: &mut Vec<u8>) {
        let mut sized = Vec::new();
        vint(body.len() as u64, &mut sized);
        sized.extend(body);
        out.extend(crc32(&sized).to_le_bytes());
        out.extend(sized);
    }

    /// A RAR 5 archive of stored files.
    pub fn rar5(entries: &[(&str, &[u8])], options: RarOptions) -> Vec<u8> {
        let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
        let mut main = Vec::new();
        vint(1, &mut main); // main archive header
        vint(0, &mut main); // header flags
        vint(if options.solid { 0x0004 } else { 0 }, &mut main);
        block5(&main, &mut out);
        for (i, (name, data)) in entries.iter().enumerate() {
            let mut head = Vec::new();
            vint(2, &mut head); // file header
            vint(0x0002, &mut head); // a data area follows
            vint(data.len() as u64, &mut head); // its size
            vint(0x0004, &mut head); // file flags: data CRC32 present
            vint(data.len() as u64, &mut head); // unpacked size
            vint(0x20, &mut head); // attributes
            head.extend(crc32(data).to_le_bytes());
            let solid = if options.solid && i > 0 { 0x40 } else { 0 };
            vint(solid, &mut head); // compression: version 0, stored, solid bit
            vint(0, &mut head); // host OS: Windows
            vint(name.len() as u64, &mut head);
            head.extend(name.as_bytes());
            block5(&head, &mut out);
            out.extend(*data);
        }
        let mut end = Vec::new();
        vint(5, &mut end); // end of archive
        vint(0, &mut end);
        vint(0, &mut end);
        block5(&end, &mut out);
        out
    }

    /// A 7z archive (LZMA2; `solid`: all files in one block).
    pub fn sevenz(entries: &[(&str, &[u8])], solid: bool) -> Vec<u8> {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter};
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut writer = ArchiveWriter::new(&mut out).unwrap();
            if solid {
                let files: Vec<ArchiveEntry> = entries
                    .iter()
                    .map(|(name, _)| ArchiveEntry::new_file(name))
                    .collect();
                let readers: Vec<sevenz_rust2::SourceReader<&[u8]>> = entries
                    .iter()
                    .map(|(_, data)| sevenz_rust2::SourceReader::new(*data))
                    .collect();
                writer.push_archive_entries(files, readers).unwrap();
            } else {
                for (name, data) in entries {
                    writer
                        .push_archive_entry(ArchiveEntry::new_file(name), Some(*data))
                        .unwrap();
                }
            }
            writer.finish().unwrap();
        }
        out.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::{fixtures::*, *};

    const XML: &[u8] = b"<ComicInfo><Series>Saga</Series><Number>3</Number></ComicInfo>";

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn containers_are_sniffed_by_magic() {
        assert_eq!(container_of(b"PK\x03\x04rest"), Some(Container::Zip));
        assert_eq!(container_of(b"Rar!\x1a\x07\x00"), Some(Container::Rar));
        assert_eq!(container_of(b"Rar!\x1a\x07\x01\x00"), Some(Container::Rar));
        assert_eq!(container_of(b"Rar!\x1a\x07\x02"), None);
        assert_eq!(
            container_of(b"7z\xbc\xaf\x27\x1c\x00"),
            Some(Container::SevenZ)
        );
        assert_eq!(container_of(b"%PDF-"), None);
        assert_eq!(container_of(b""), None);
    }

    #[test]
    fn zip_pages_stored_with_backslashes_can_be_read() {
        // Review X5: listed as `Saga/p01.jpg`, looked up verbatim, never found.
        let dir = tempfile::tempdir().unwrap();
        let bytes = crate::extract::test_files::zip_with(&[
            ("Saga\\p01.jpg", "one"),
            ("Saga\\p02.jpg", "two"),
        ]);
        let path = write(dir.path(), "win.cbz", &bytes);
        let raw = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        assert!(
            raw.file_names().all(|n| n.contains('\\')),
            "stored as written"
        );
        let entries = list(&path, Container::Zip).unwrap();
        assert_eq!(names(&entries), ["Saga/p01.jpg", "Saga/p02.jpg"]);
        for (entry, want) in entries.iter().zip([&b"one"[..], b"two"]) {
            let (got, _) = read(&path, Container::Zip, &entry.name, 64, None).unwrap();
            assert_eq!(got, want);
        }
        let run = read_run(&path, Container::Zip, &["Saga/p02.jpg"], 64, 64, None).unwrap();
        assert_eq!(run, [("Saga/p02.jpg".to_owned(), b"two".to_vec())]);
    }

    #[test]
    fn rar4_and_rar5_list_and_read() {
        let dir = tempfile::tempdir().unwrap();
        let files: &[(&str, &[u8])] = &[
            ("pages/page10.jpg", b"ten"),
            ("pages/page2.jpg", b"two"),
            ("ComicInfo.xml", XML),
        ];
        for (name, bytes) in [
            ("a.cbr", rar4(files, RarOptions::default())),
            ("b.cbr", rar5(files, RarOptions::default())),
        ] {
            let path = write(dir.path(), name, &bytes);
            assert_eq!(sniff(&path).unwrap(), Some(Container::Rar));
            let entries = list(&path, Container::Rar).unwrap();
            assert_eq!(
                names(&entries),
                ["pages/page10.jpg", "pages/page2.jpg", "ComicInfo.xml"],
                "{name}"
            );
            assert_eq!(entries[1].size, 3);
            let (bytes, _) = read(&path, Container::Rar, "pages/page2.jpg", 64, None).unwrap();
            assert_eq!(bytes, b"two");
            let (xml, _) = read(&path, Container::Rar, "ComicInfo.xml", 1024, None).unwrap();
            assert_eq!(xml, XML);
            // Limits: too large, missing.
            let err = read(&path, Container::Rar, "ComicInfo.xml", 10, None).unwrap_err();
            assert!(err.to_string().contains("larger"), "{err}");
            assert!(read(&path, Container::Rar, "nope.jpg", 64, None).is_err());
        }
    }

    #[test]
    fn rar_budget_is_taken_while_the_bytes_are_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            dir.path(),
            "a.cbr",
            &rar4(&[("p.jpg", b"12345")], RarOptions::default()),
        );
        let budget = ByteBudget::new(100);
        let (_, permit) = read(&path, Container::Rar, "p.jpg", 64, Some(&budget)).unwrap();
        assert_eq!(*budget.used.lock().unwrap(), 5);
        drop(permit);
        assert_eq!(*budget.used.lock().unwrap(), 0);
    }

    #[test]
    fn encrypted_rar_entries_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let options = RarOptions {
            encrypted: &[0],
            ..RarOptions::default()
        };
        let path = write(
            dir.path(),
            "a.cbr",
            &rar4(&[("cover.jpg", b"secret"), ("p2.jpg", b"open")], options),
        );
        let entries = list(&path, Container::Rar).unwrap();
        assert_eq!(
            names(&entries),
            ["p2.jpg"],
            "encrypted entries are not listed"
        );
        let err = read(&path, Container::Rar, "cover.jpg", 64, None).unwrap_err();
        assert!(err.to_string().contains("encrypted"), "{err}");
    }

    #[test]
    fn solid_archives_cap_the_bytes_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![7u8; 4000];
        let files: &[(&str, &[u8])] = &[("p1.jpg", &big), ("p2.jpg", &big), ("ComicInfo.xml", XML)];
        let solid = RarOptions {
            solid: true,
            ..RarOptions::default()
        };
        for (name, bytes, container) in [
            ("a.cbr", rar4(files, solid), Container::Rar),
            ("b.cbr", rar5(files, solid), Container::Rar),
            ("c.cb7", sevenz(files, true), Container::SevenZ),
        ] {
            let path = write(dir.path(), name, &bytes);
            let read_capped = |cap| match container {
                Container::Rar => rar::read(&path, "ComicInfo.xml", 1024, None, cap),
                _ => sevenz::read(&path, "ComicInfo.xml", 1024, None, cap),
            };
            let (xml, _) = read_capped(10_000).unwrap();
            assert_eq!(xml, XML, "{name}");
            let err = read_capped(5000).unwrap_err().to_string();
            assert!(err.contains("solid archive"), "{name}: {err}");
        }
    }

    #[test]
    fn runs_read_several_entries_in_one_pass_within_the_caps() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![7u8; 4000];
        let files: &[(&str, &[u8])] = &[
            ("skip.bin", &big),
            ("p1.jpg", b"one"),
            ("p2.jpg", b"two"),
            ("p3.jpg", b"three"),
        ];
        let solid = RarOptions {
            solid: true,
            ..RarOptions::default()
        };
        for (name, bytes, container) in [
            ("a.cbr", rar5(files, solid), Container::Rar),
            ("b.cb7", sevenz(files, true), Container::SevenZ),
            ("c.cbr", rar4(files, RarOptions::default()), Container::Rar),
        ] {
            let path = write(dir.path(), name, &bytes);
            assert_eq!(
                is_solid(&path, container).unwrap(),
                name != "c.cbr",
                "{name}"
            );
            let run = read_run(
                &path,
                container,
                &["p1.jpg", "p2.jpg", "p3.jpg"],
                64,
                1 << 20,
                None,
            )
            .unwrap();
            let got: Vec<(&str, &[u8])> = run
                .iter()
                .map(|(n, b)| (n.as_str(), b.as_slice()))
                .collect();
            assert_eq!(
                got,
                [
                    ("p1.jpg", &b"one"[..]),
                    ("p2.jpg", b"two"),
                    ("p3.jpg", b"three")
                ],
                "{name}"
            );
            // `keep` stops the run (at least one entry comes back).
            let run = read_run(&path, container, &["p1.jpg", "p2.jpg"], 64, 1, None).unwrap();
            assert_eq!(run.len(), 1, "{name}");
            // Entries over `max` are left out.
            let run = read_run(&path, container, &["p3.jpg"], 4, 1 << 20, None).unwrap();
            assert!(run.is_empty(), "{name}");
        }
        // The skipped bytes are capped in a solid archive.
        let path = write(dir.path(), "d.cbr", &rar5(files, solid));
        assert!(rar::read_run(&path, &["p1.jpg"], 64, 1 << 20, 100).is_err());
        let path = write(dir.path(), "e.cb7", &sevenz(files, true));
        assert!(sevenz::read_run(&path, &["p1.jpg"], 64, 1 << 20, 100).is_err());
        assert!(!is_solid(&path, Container::Zip).unwrap());
    }

    #[test]
    fn sevenz_lists_and_reads_solid_and_not() {
        let dir = tempfile::tempdir().unwrap();
        let files: &[(&str, &[u8])] = &[
            ("b/page02.png", b"two"),
            ("b/page01.png", b"one"),
            ("ComicInfo.xml", XML),
        ];
        for solid in [false, true] {
            let path = write(dir.path(), "x.cb7", &sevenz(files, solid));
            assert_eq!(sniff(&path).unwrap(), Some(Container::SevenZ));
            let entries = list(&path, Container::SevenZ).unwrap();
            assert_eq!(
                names(&entries),
                ["b/page02.png", "b/page01.png", "ComicInfo.xml"]
            );
            let (bytes, _) = read(&path, Container::SevenZ, "b/page01.png", 64, None).unwrap();
            assert_eq!(bytes, b"one");
            let (xml, _) = read(&path, Container::SevenZ, "ComicInfo.xml", 1024, None).unwrap();
            assert_eq!(xml, XML);
            assert!(read(&path, Container::SevenZ, "ComicInfo.xml", 5, None).is_err());
        }
    }

    #[test]
    fn broken_archives_are_errors_not_panics() {
        let dir = tempfile::tempdir().unwrap();
        let good = rar5(&[("p.jpg", b"abc")], RarOptions::default());
        let sz = sevenz(&[("p.jpg", b"abc")], false);
        let mut huge_header = sz.clone();
        huge_header[20..28].copy_from_slice(&(1u64 << 40).to_le_bytes());
        let cases: Vec<(&str, Vec<u8>, Container)> = vec![
            ("trunc.cbr", good[..good.len() / 2].to_vec(), Container::Rar),
            ("magic.cbr", b"Rar!\x1a\x07\x00".to_vec(), Container::Rar),
            (
                "rar5magic.cbr",
                b"Rar!\x1a\x07\x01\x00".to_vec(),
                Container::Rar,
            ),
            ("trunc.cb7", sz[..sz.len() / 2].to_vec(), Container::SevenZ),
            (
                "magic.cb7",
                b"7z\xbc\xaf\x27\x1c".to_vec(),
                Container::SevenZ,
            ),
            ("huge.cb7", huge_header, Container::SevenZ),
        ];
        for (name, bytes, container) in cases {
            let path = write(dir.path(), name, &bytes);
            let listed = list(&path, container);
            let read = read(&path, container, "p.jpg", 64, None);
            assert!(
                listed.is_err() || read.is_err() || read.as_ref().is_ok_and(|(b, _)| b == b"abc"),
                "{name}: {listed:?}"
            );
            if let Err(ReadError::Io(e)) = &read {
                panic!("{name}: content problems are not I/O errors: {e}");
            }
        }
        let err = list(&dir.path().join("huge.cb7"), Container::SevenZ).unwrap_err();
        assert!(err.to_string().contains("header"), "{err}");
    }

    fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(w, h, image::Rgb(rgb))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    const FIXTURE_XML: &str = "<?xml version=\"1.0\"?>
<ComicInfo><Series>Saga</Series><Volume>1</Volume><Number>1</Number><Publisher>Image</Publisher><Year>2012</Year></ComicInfo>
";

    fn fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    /// Writes the committed fixtures in `tests/fixtures/` (run with `--ignored` after
    /// changing them): a RAR 4, a RAR 5 (solid), a 7z and a ZIP named `.cbr`, each with
    /// a red 40×60 `cover.png` after a blue page and a ComicInfo.xml.
    #[test]
    #[ignore]
    fn write_committed_fixtures() {
        let (page, cover) = (png(30, 45, [0, 0, 200]), png(40, 60, [200, 0, 0]));
        let files: &[(&str, &[u8])] = &[
            ("Saga 001/page01.png", &page),
            ("Saga 001/cover.png", &cover),
            ("ComicInfo.xml", FIXTURE_XML.as_bytes()),
        ];
        let dir = fixture_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let solid = RarOptions {
            solid: true,
            ..RarOptions::default()
        };
        std::fs::write(dir.join("rar4.cbr"), rar4(files, RarOptions::default())).unwrap();
        std::fs::write(dir.join("rar5-solid.cbr"), rar5(files, solid)).unwrap();
        std::fs::write(dir.join("comic.cb7"), sevenz(files, true)).unwrap();
        let zip: Vec<(&str, &[u8])> = files.to_vec();
        let mut out = std::io::Cursor::new(Vec::new());
        {
            use std::io::Write;
            let mut writer = zip::ZipWriter::new(&mut out);
            for (name, data) in zip {
                writer
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        std::fs::write(dir.join("zip-named.cbr"), out.into_inner()).unwrap();
    }

    #[test]
    fn committed_fixtures_read() {
        for (name, container) in [
            ("rar4.cbr", Container::Rar),
            ("rar5-solid.cbr", Container::Rar),
            ("comic.cb7", Container::SevenZ),
            ("zip-named.cbr", Container::Zip),
        ] {
            let path = fixture_dir().join(name);
            assert_eq!(sniff(&path).unwrap(), Some(container), "{name}");
            let entries = list(&path, container).unwrap();
            assert_eq!(entries.len(), 3, "{name}");
            let (xml, _) = read(&path, container, "ComicInfo.xml", 4096, None).unwrap();
            assert_eq!(xml, FIXTURE_XML.as_bytes(), "{name}");
        }
    }
}
