//! Finding and decoding the cover image of a file: the first page of a comic archive
//! (CBZ, CBR or CB7, by the container it really is), the OPF cover of an EPUB, the
//! largest image on the first page of a PDF.
//!
//! Every reader is bounded: archive entries larger than [`MAX_ENTRY_BYTES`] are not read,
//! PDFs larger than the extraction cap are not opened, and decoding stops at
//! [`MAX_DECODE_BYTES`] of pixels.

use crate::extract::{
    archive::{self, Container},
    xml, ByteBudget, Permit, ReadError, COMIC_7Z, COMIC_RAR, COMIC_ZIP, RAR, SEVEN_Z,
};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

/// Largest compressed image read out of an archive or a PDF.
pub(crate) const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// Largest decoded image (bytes of pixels) we hold in memory.
pub(crate) const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;
/// Largest image side we decode.
const MAX_SIDE: u32 = 20_000;
/// Largest metadata or XHTML file read out of an EPUB.
const MAX_TEXT_BYTES: u64 = 4 * 1024 * 1024;

/// Image file extensions we can decode (the `image` features we build with).
const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp"];

/// The kind of file a cover is read from, by media type and extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A comic archive or another archive of images (ZIP, RAR or 7z; the container is
    /// sniffed when it is read).
    ImageArchive,
    Epub,
    Pdf,
    /// A plain image file (TTRPG maps, scans).
    Image,
    /// Everything else: no cover.
    Unsupported,
}

pub(crate) fn kind(path: &Path, media_type: &str) -> Kind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match (media_type, ext.as_str()) {
        ("application/epub+zip", _) | ("application/zip", "epub") => Kind::Epub,
        (COMIC_ZIP | COMIC_RAR | COMIC_7Z | RAR | SEVEN_Z, _) | ("application/zip", _) => {
            Kind::ImageArchive
        }
        ("application/pdf", _) => Kind::Pdf,
        ("image/jpeg" | "image/png" | "image/gif" | "image/webp", _) => Kind::Image,
        _ => Kind::Unsupported,
    }
}

/// The cover of the file at `path`, decoded. `Ok(None)`: the file has no cover we can
/// read (no images, an unsupported format, an encrypted PDF). `Err`: the file could
/// not be read or decoded.
pub(crate) fn cover(
    path: &Path,
    media_type: &str,
    budget: Option<&ByteBudget>,
) -> Result<Option<DynamicImage>, ReadError> {
    match kind(path, media_type) {
        Kind::ImageArchive => archive_cover(path, budget),
        Kind::Epub => epub_cover(path, budget),
        Kind::Pdf => pdf::cover(path),
        Kind::Image => {
            let size = std::fs::metadata(path)?.len();
            if size > MAX_ENTRY_BYTES {
                return Err(format!("image larger than {MAX_ENTRY_BYTES} bytes").into());
            }
            let _permit = budget.map(|b| b.acquire(size));
            let bytes = std::fs::read(path)?;
            Ok(Some(decode(&bytes, None)?))
        }
        Kind::Unsupported => Ok(None),
    }
}

/// Decode an encoded image (format guessed from its bytes unless given), within the
/// memory limits.
pub(crate) fn decode(bytes: &[u8], format: Option<ImageFormat>) -> Result<DynamicImage, String> {
    let reader = match format {
        Some(format) => ImageReader::with_format(Cursor::new(bytes), format),
        None => ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| e.to_string())?,
    };
    let mut reader = reader;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    reader.decode().map_err(|e| e.to_string())
}

pub(crate) fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    IMAGE_EXTENSIONS
        .iter()
        .any(|ext| lower.rsplit_once('.').is_some_and(|(_, e)| e == *ext))
}

/// Entries that are not pages: folders, macOS resource forks, hidden files.
pub(crate) fn is_junk_entry(name: &str) -> bool {
    name.ends_with('/')
        || name
            .split('/')
            .any(|part| part.eq_ignore_ascii_case("__MACOSX") || part.starts_with('.'))
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<File>, ReadError> {
    crate::extract::open_zip(path)
}

/// Bytes of the entry `name` (at most `max`), with the share of `budget` they take
/// (held by the caller until the bytes are decoded).
fn read_entry<'b>(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
    max: u64,
    budget: Option<&'b ByteBudget>,
) -> Result<(Vec<u8>, Option<Permit<'b>>), ReadError> {
    let entry = archive.by_name(name)?;
    if entry.size() > max {
        return Err(format!("{name} is larger than {max} bytes").into());
    }
    let permit = budget.map(|b| b.acquire(entry.size()));
    let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
    entry.take(max).read_to_end(&mut bytes)?;
    Ok((bytes, permit))
}

/// The page used as a CBZ cover: an image named `cover*` if there is one, else the
/// first image in natural order (`page2` before `page10`).
pub(crate) fn pick_zip_cover<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let images: Vec<&str> = names
        .into_iter()
        .filter(|n| !is_junk_entry(n) && is_image_name(n))
        .collect();
    let is_cover = |name: &&str| {
        let file = name.rsplit('/').next().unwrap_or(name);
        file.to_lowercase().starts_with("cover")
    };
    let first = |names: Vec<&'a str>| {
        names
            .into_iter()
            .min_by_key(|n| (crate::catalog::natural_sort_key(n), n.to_string()))
    };
    let covers: Vec<&str> = images.iter().copied().filter(is_cover).collect();
    if covers.is_empty() {
        first(images)
    } else {
        first(covers)
    }
}

/// The cover of a comic archive of any container: a ZIP is read here, RAR and 7z
/// through [`crate::extract::archive`] (same page choice, limits and budget).
fn archive_cover(
    path: &Path,
    budget: Option<&ByteBudget>,
) -> Result<Option<DynamicImage>, ReadError> {
    let container = match archive::sniff(path)? {
        // Unknown magic: a ZIP with data in front still has its directory at the end.
        None | Some(Container::Zip) => return zip_cover(path, budget),
        Some(container) => container,
    };
    let entries = archive::list(path, container)?;
    let Some(name) = pick_zip_cover(entries.iter().map(|e| e.name.as_str())).map(str::to_owned)
    else {
        return Ok(None);
    };
    let (bytes, _permit) = archive::read(path, container, &name, MAX_ENTRY_BYTES, budget)?;
    Ok(Some(decode(&bytes, None)?))
}

fn zip_cover(path: &Path, budget: Option<&ByteBudget>) -> Result<Option<DynamicImage>, ReadError> {
    let mut archive = open_zip(path)?;
    let Some(name) = pick_zip_cover(archive.file_names()).map(str::to_owned) else {
        return Ok(None);
    };
    let (bytes, _permit) = read_entry(&mut archive, &name, MAX_ENTRY_BYTES, budget)?;
    Ok(Some(decode(&bytes, None)?))
}

/// `href` (relative to the archive entry `base`, URL-encoded, maybe with a fragment)
/// as an archive entry name.
pub(crate) fn resolve_href(base: &str, href: &str) -> String {
    let href = href.split(['#', '?']).next().unwrap_or_default();
    let href = percent_decode(href);
    let mut parts: Vec<&str> = match base.rfind('/') {
        Some(i) if !href.starts_with('/') => base[..i].split('/').collect(),
        _ => Vec::new(),
    };
    for part in href.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The archive's spelling of `name` (exact, else case-insensitive).
fn find_name(archive: &zip::ZipArchive<File>, name: &str) -> Option<String> {
    if archive.index_for_name(name).is_some() {
        return Some(name.to_owned());
    }
    archive
        .file_names()
        .find(|n| n.eq_ignore_ascii_case(name))
        .map(str::to_owned)
}

fn entry_text(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
) -> Result<Option<String>, ReadError> {
    let Some(name) = find_name(archive, name) else {
        return Ok(None);
    };
    let (bytes, _) = read_entry(archive, &name, MAX_TEXT_BYTES, None)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// What the OPF says about the cover.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct OpfCover {
    /// Archive entry of the cover image, if the OPF names one.
    pub image: Option<String>,
    /// Archive entries of documents to look into for an image, in order (a cover page
    /// named by `<meta name="cover">`, then the first spine document).
    pub documents: Vec<String>,
}

/// Find the cover in an OPF document at archive path `opf_path`: an item with
/// `properties="cover-image"` (EPUB 3), else the item named by
/// `<meta name="cover" content="id">` (EPUB 2), else an image item whose id or file
/// name says `cover`; documents to search otherwise.
pub(crate) fn opf_cover(opf_path: &str, text: &str) -> OpfCover {
    let Ok(elements) = xml::elements(text) else {
        return OpfCover::default();
    };
    struct Item<'a> {
        id: &'a str,
        href: &'a str,
        media: &'a str,
        properties: &'a str,
    }
    let items: Vec<Item> = elements
        .iter()
        .filter(|e| e.name == "item")
        .filter_map(|e| {
            Some(Item {
                id: e.attr("id").unwrap_or_default(),
                href: e.attr("href")?,
                media: e.attr("media-type").unwrap_or_default(),
                properties: e.attr("properties").unwrap_or_default(),
            })
        })
        .collect();
    let is_image = |item: &Item| item.media.starts_with("image/") || is_image_name(item.href);
    let resolve = |item: &Item| resolve_href(opf_path, item.href);
    let mut found = OpfCover::default();

    let by_property = items
        .iter()
        .find(|i| i.properties.split_whitespace().any(|p| p == "cover-image"));
    let meta_id = elements
        .iter()
        .find(|e| e.name == "meta" && e.attr("name") == Some("cover"))
        .and_then(|e| e.attr("content"));
    let by_meta = meta_id.and_then(|id| items.iter().find(|i| i.id == id));
    if let Some(item) = by_property.filter(|i| is_image(i)) {
        found.image = Some(resolve(item));
    } else if let Some(item) = by_meta {
        if is_image(item) {
            found.image = Some(resolve(item));
        } else {
            found.documents.push(resolve(item));
        }
    }
    if found.image.is_none() {
        found.image = items
            .iter()
            .filter(|i| is_image(i))
            .find(|i| {
                i.id.to_ascii_lowercase().contains("cover")
                    || i.href
                        .rsplit('/')
                        .next()
                        .unwrap_or(i.href)
                        .to_ascii_lowercase()
                        .starts_with("cover")
            })
            .map(resolve);
    }
    let first_spine = elements
        .iter()
        .find(|e| e.name == "itemref")
        .and_then(|e| e.attr("idref"))
        .and_then(|id| items.iter().find(|i| i.id == id));
    if let Some(item) = first_spine {
        let doc = resolve(item);
        if !found.documents.contains(&doc) {
            found.documents.push(doc);
        }
    }
    found
}

/// The first image an (X)HTML document at archive path `doc_path` shows (`<img src>`
/// or SVG `<image href>`), as an archive entry.
pub(crate) fn first_image_in(doc_path: &str, text: &str) -> Option<String> {
    let elements = xml::elements(text).ok()?;
    elements.iter().find_map(|e| match e.name.as_str() {
        "img" => e.attr("src").map(|src| resolve_href(doc_path, src)),
        "image" => e.attr("href").map(|href| resolve_href(doc_path, href)),
        _ => None,
    })
}

fn epub_cover(path: &Path, budget: Option<&ByteBudget>) -> Result<Option<DynamicImage>, ReadError> {
    let mut archive = open_zip(path)?;
    let container = entry_text(&mut archive, "META-INF/container.xml")?;
    let opf_path = container
        .and_then(|text| {
            xml::elements(&text)
                .ok()?
                .into_iter()
                .find(|e| e.name == "rootfile")
                .and_then(|e| e.attr("full-path").map(str::to_owned))
        })
        .or_else(|| {
            archive
                .file_names()
                .find(|n| n.to_ascii_lowercase().ends_with(".opf"))
                .map(str::to_owned)
        });
    let Some(opf_path) = opf_path else {
        return Ok(None);
    };
    let Some(opf) = entry_text(&mut archive, &opf_path)? else {
        return Ok(None);
    };
    let found = opf_cover(&opf_path, &opf);
    let mut candidates: Vec<String> = found.image.into_iter().collect();
    for doc in &found.documents {
        if let Some(text) = entry_text(&mut archive, doc)? {
            if let Some(image) = first_image_in(doc, &text) {
                candidates.push(image);
            }
        }
    }
    for candidate in candidates {
        let Some(name) = find_name(&archive, &candidate) else {
            continue;
        };
        let (bytes, _permit) = read_entry(&mut archive, &name, MAX_ENTRY_BYTES, budget)?;
        // SVG covers and other formats we cannot decode: try the next candidate.
        if let Ok(image) = decode(&bytes, None) {
            return Ok(Some(image));
        }
    }
    Ok(None)
}

pub(crate) mod pdf {
    //! The largest image on the first page of a PDF, when it is a JPEG (`DCTDecode`)
    //! or raw / Flate-compressed 8-bit gray, RGB or CMYK pixels. There is no page
    //! renderer: a page made of text and vector art has no cover.
    //!
    //! Loading uses lopdf with every stream's data dropped (only its dictionary is
    //! kept), so memory stays near the file size; the chosen image's bytes are then read
    //! from the file directly, at the object's offset from the cross-reference table.

    use super::{decode, MAX_DECODE_BYTES, MAX_ENTRY_BYTES, MAX_SIDE};
    use crate::extract::{pdfsafe, ReadError};
    use image::{DynamicImage, GrayImage, ImageFormat, RgbImage};
    use lopdf::{Dictionary, Document, Object, ObjectId};
    use std::{
        fs::File,
        io::{Read, Seek, SeekFrom},
        path::Path,
    };

    /// How deep Form XObjects are followed.
    const MAX_FORM_DEPTH: usize = 2;
    /// How far into the file the `%PDF-` header is looked for.
    const HEADER_SEARCH: usize = 64 * 1024;

    /// How far past an object's offset the `stream` keyword is looked for.
    const STREAM_SEARCH: u64 = 64 * 1024;

    /// Replace every stream other than object and xref streams by its dictionary:
    /// nothing but the dictionaries is kept in memory.
    fn keep_dicts(id: ObjectId, object: &mut Object) -> Option<(ObjectId, Object)> {
        pdfsafe::guard_object_stream(object);
        if let Object::Stream(stream) = object {
            if !stream.dict.has_type(b"ObjStm") && !stream.dict.has_type(b"XRef") {
                *object = Object::Dictionary(std::mem::take(&mut stream.dict));
            }
        }
        Some((id, object.clone()))
    }

    /// An image XObject on the page.
    struct Candidate {
        id: ObjectId,
        dict: Dictionary,
        area: u64,
    }

    pub(crate) fn cover(path: &Path) -> Result<Option<DynamicImage>, ReadError> {
        let size = std::fs::metadata(path)?.len();
        if size > crate::extract::MAX_PDF_BYTES {
            return Err(format!(
                "skipped: larger than {} bytes",
                crate::extract::MAX_PDF_BYTES
            )
            .into());
        }
        // Nesting pre-scan, then lopdf (and the page walk) on a big stack.
        pdfsafe::on_big_stack(|| cover_of(path))?
    }

    fn cover_of(path: &Path) -> Result<Option<DynamicImage>, ReadError> {
        let doc = pdfsafe::load_filtered(path, keep_dicts)?;
        if doc.trailer.get(b"Encrypt").is_ok() {
            return Ok(None);
        }
        let Some(&page) = doc.get_pages().get(&1) else {
            return Ok(None);
        };
        let (direct, ids) = doc.get_page_resources(page).map_err(|e| e.to_string())?;
        let mut resources: Vec<&Dictionary> = direct.into_iter().collect();
        resources.extend(ids.into_iter().filter_map(|id| doc.get_dictionary(id).ok()));
        let mut candidates = Vec::new();
        for res in resources {
            collect_images(&doc, res, 0, &mut candidates);
        }
        candidates.sort_by_key(|c| std::cmp::Reverse(c.area));
        let header = header_offset(path)?;
        for candidate in candidates {
            match decode_image(&doc, path, header, candidate.id, &candidate.dict) {
                Ok(Some(image)) => return Ok(Some(image)),
                Ok(None) => {}
                Err(e) => {
                    tracing::debug!(path = %path.display(), error = %e, "pdf image not decoded")
                }
            }
        }
        Ok(None)
    }

    fn deref<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Object> {
        doc.dereference(object).ok().map(|(_, o)| o)
    }

    fn int(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<i64> {
        deref(doc, dict.get(key).ok()?)?.as_i64().ok()
    }

    fn collect_images(
        doc: &Document,
        resources: &Dictionary,
        depth: usize,
        out: &mut Vec<Candidate>,
    ) {
        let Some(xobjects) = resources
            .get(b"XObject")
            .ok()
            .and_then(|o| deref(doc, o))
            .and_then(|o| o.as_dict().ok())
        else {
            return;
        };
        for (_, object) in xobjects.iter() {
            // Streams are always indirect objects.
            let Ok(id) = object.as_reference() else {
                continue;
            };
            let Ok(dict) = doc.get_dictionary(id) else {
                continue;
            };
            let subtype = dict.get(b"Subtype").and_then(Object::as_name).ok();
            match subtype {
                Some(b"Image") => {
                    let width = int(doc, dict, b"Width").unwrap_or(0).max(0);
                    let height = int(doc, dict, b"Height").unwrap_or(0).max(0);
                    out.push(Candidate {
                        id,
                        dict: dict.clone(),
                        area: width.unsigned_abs() * height.unsigned_abs(),
                    });
                }
                Some(b"Form") if depth < MAX_FORM_DEPTH => {
                    if let Some(inner) = dict
                        .get(b"Resources")
                        .ok()
                        .and_then(|o| deref(doc, o))
                        .and_then(|o| o.as_dict().ok())
                    {
                        collect_images(doc, inner, depth + 1, out);
                    }
                }
                _ => {}
            }
        }
    }

    /// Where the `%PDF-` header starts (lopdf's stream offsets count from there).
    fn header_offset(path: &Path) -> std::io::Result<u64> {
        let mut head = Vec::with_capacity(HEADER_SEARCH);
        File::open(path)?
            .take(HEADER_SEARCH as u64)
            .read_to_end(&mut head)?;
        Ok(head.windows(5).position(|w| w == b"%PDF-").unwrap_or(0) as u64)
    }

    /// The single filter of an image (none, or one name / a one-element array) and
    /// its parameters.
    fn single_filter<'a>(
        doc: &'a Document,
        dict: &'a Dictionary,
    ) -> Result<(Option<&'a [u8]>, Option<&'a Dictionary>), String> {
        let params = |o: &'a Object| -> Option<&'a Dictionary> {
            let o = deref(doc, o)?;
            match o {
                Object::Array(a) => a.first().and_then(|p| deref(doc, p)?.as_dict().ok()),
                o => o.as_dict().ok(),
            }
        };
        let parms = dict.get(b"DecodeParms").ok().and_then(params);
        let Ok(filter) = dict.get(b"Filter") else {
            return Ok((None, parms));
        };
        match deref(doc, filter) {
            Some(Object::Name(name)) => Ok((Some(name.as_slice()), parms)),
            Some(Object::Array(names)) if names.is_empty() => Ok((None, parms)),
            Some(Object::Array(names)) if names.len() == 1 => Ok((names[0].as_name().ok(), parms)),
            _ => Err("chained filters".into()),
        }
    }

    fn components(doc: &Document, dict: &Dictionary) -> Option<usize> {
        let space = deref(doc, dict.get(b"ColorSpace").ok()?)?;
        match space {
            Object::Name(name) => match name.as_slice() {
                b"DeviceGray" | b"CalGray" | b"G" => Some(1),
                b"DeviceRGB" | b"CalRGB" | b"RGB" => Some(3),
                b"DeviceCMYK" | b"CMYK" => Some(4),
                _ => None,
            },
            Object::Array(parts) => match parts.first()?.as_name().ok()? {
                b"ICCBased" => {
                    let icc = deref(doc, parts.get(1)?)?.as_dict().ok()?;
                    match int(doc, icc, b"N")? {
                        n @ (1 | 3 | 4) => usize::try_from(n).ok(),
                        _ => None,
                    }
                }
                b"CalRGB" => Some(3),
                b"CalGray" => Some(1),
                _ => None,
            },
            _ => None,
        }
    }

    /// File offset of the data of stream object `id`: after the `stream` keyword and
    /// its end of line, which follow the object's dictionary.
    fn stream_start(doc: &Document, path: &Path, header: u64, id: ObjectId) -> Result<u64, String> {
        let Some(lopdf::xref::XrefEntry::Normal { offset, .. }) = doc.reference_table.get(id.0)
        else {
            return Err("stream is not in the cross-reference table".into());
        };
        let at = header + u64::from(*offset);
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
        let mut window = Vec::new();
        file.take(STREAM_SEARCH)
            .read_to_end(&mut window)
            .map_err(|e| e.to_string())?;
        let mut from = 0;
        while let Some(pos) = window[from..].windows(6).position(|w| w == b"stream") {
            let pos = from + pos;
            let after = &window[pos + 6..];
            let eol = if after.starts_with(b"\r\n") {
                2
            } else if after.starts_with(b"\n") || after.starts_with(b"\r") {
                1
            } else {
                0
            };
            let keyword = pos == 0 || !window[pos - 1].is_ascii_alphabetic();
            if eol > 0 && keyword {
                return Ok(at + (pos + 6 + eol) as u64);
            }
            from = pos + 6;
        }
        Err("stream keyword not found".into())
    }

    /// Decode one image XObject, or `None` when its encoding is not supported.
    fn decode_image(
        doc: &Document,
        path: &Path,
        header: u64,
        id: ObjectId,
        dict: &Dictionary,
    ) -> Result<Option<DynamicImage>, String> {
        if dict
            .get(b"ImageMask")
            .and_then(Object::as_bool)
            .unwrap_or(false)
        {
            return Ok(None);
        }
        let Some(length) = int(doc, dict, b"Length").and_then(|l| u64::try_from(l).ok()) else {
            return Ok(None);
        };
        if length > MAX_ENTRY_BYTES {
            return Err(format!("image larger than {MAX_ENTRY_BYTES} bytes"));
        }
        let (filter, parms) = single_filter(doc, dict)?;
        let width = int(doc, dict, b"Width").unwrap_or(0);
        let height = int(doc, dict, b"Height").unwrap_or(0);
        let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
            return Ok(None);
        };
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return Ok(None);
        }
        let read = || -> Result<Vec<u8>, String> {
            let start = stream_start(doc, path, header, id)?;
            let mut file = File::open(path).map_err(|e| e.to_string())?;
            file.seek(SeekFrom::Start(start))
                .map_err(|e| e.to_string())?;
            let mut bytes = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
            file.take(length)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            Ok(bytes)
        };
        match filter {
            Some(b"DCTDecode" | b"DCT") => decode(&read()?, Some(ImageFormat::Jpeg)).map(Some),
            None | Some(b"FlateDecode" | b"Fl") => {
                if int(doc, dict, b"BitsPerComponent") != Some(8) {
                    return Ok(None);
                }
                let Some(comps) = components(doc, dict) else {
                    return Ok(None);
                };
                let row = width as usize * comps;
                let expected = row as u64 * u64::from(height);
                if expected > MAX_DECODE_BYTES {
                    return Err("image too large to decode".into());
                }
                let raw = read()?;
                let predictor = parms.and_then(|p| int(doc, p, b"Predictor")).unwrap_or(1);
                let pixels = if filter.is_some() {
                    let png = (10..=15).contains(&predictor);
                    let limit = expected + if png { u64::from(height) } else { 0 };
                    let data = inflate(&raw, limit)?;
                    if png {
                        unpredict_png(&data, row, comps)?
                    } else if predictor == 1 {
                        data
                    } else {
                        return Ok(None);
                    }
                } else {
                    raw
                };
                Ok(raw_image(pixels, width, height, comps))
            }
            _ => Ok(None),
        }
    }

    /// Inflate a zlib stream, reading at most `limit` bytes of output.
    fn inflate(data: &[u8], limit: u64) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let decoder = flate2::read::ZlibDecoder::new(data);
        match decoder.take(limit).read_to_end(&mut out) {
            Ok(_) => Ok(out),
            // Truncated or slightly damaged streams: keep what decoded.
            Err(_) if !out.is_empty() => Ok(out),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Undo PNG row predictors (PDF `Predictor` 10–15): each row starts with its
    /// filter type byte.
    pub(crate) fn unpredict_png(data: &[u8], row: usize, bpp: usize) -> Result<Vec<u8>, String> {
        let stride = row + 1;
        let rows = data.len() / stride;
        let mut out = vec![0u8; rows * row];
        for r in 0..rows {
            let line = &data[r * stride + 1..(r + 1) * stride];
            let kind = data[r * stride];
            let (done, rest) = out.split_at_mut(r * row);
            let prev = if r == 0 {
                None
            } else {
                Some(&done[(r - 1) * row..])
            };
            let cur = &mut rest[..row];
            for i in 0..row {
                let a = if i >= bpp { cur[i - bpp] } else { 0 };
                let b = prev.map_or(0, |p| p[i]);
                let c = if i >= bpp {
                    prev.map_or(0, |p| p[i - bpp])
                } else {
                    0
                };
                let x = line[i];
                cur[i] = match kind {
                    0 => x,
                    1 => x.wrapping_add(a),
                    2 => x.wrapping_add(b),
                    3 => x.wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                    4 => x.wrapping_add(paeth(a, b, c)),
                    other => return Err(format!("unknown PNG filter {other}")),
                };
            }
        }
        Ok(out)
    }

    fn paeth(a: u8, b: u8, c: u8) -> u8 {
        let p = i16::from(a) + i16::from(b) - i16::from(c);
        let (pa, pb, pc) = (
            (p - i16::from(a)).abs(),
            (p - i16::from(b)).abs(),
            (p - i16::from(c)).abs(),
        );
        if pa <= pb && pa <= pc {
            a
        } else if pb <= pc {
            b
        } else {
            c
        }
    }

    /// An image from raw 8-bit samples; `None` when there are too few of them.
    fn raw_image(
        mut pixels: Vec<u8>,
        width: u32,
        height: u32,
        comps: usize,
    ) -> Option<DynamicImage> {
        let needed = width as usize * height as usize * comps;
        if pixels.len() < needed {
            return None;
        }
        pixels.truncate(needed);
        match comps {
            1 => GrayImage::from_raw(width, height, pixels).map(DynamicImage::ImageLuma8),
            3 => RgbImage::from_raw(width, height, pixels).map(DynamicImage::ImageRgb8),
            4 => {
                let rgb: Vec<u8> = pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| {
                        let k = 255 - u16::from(p[3]);
                        let ch = |v: u8| ((255 - u16::from(v)) * k / 255) as u8;
                        [ch(p[0]), ch(p[1]), ch(p[2])]
                    })
                    .collect();
                RgbImage::from_raw(width, height, rgb).map(DynamicImage::ImageRgb8)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_cover_prefers_cover_then_natural_order() {
        let names = [
            "page10.jpg",
            "page2.jpg",
            "ComicInfo.xml",
            "__MACOSX/._page1.jpg",
        ];
        assert_eq!(pick_zip_cover(names), Some("page2.jpg"));
        let names = ["001.jpg", "x/Cover.png", ".hidden.jpg"];
        assert_eq!(pick_zip_cover(names), Some("x/Cover.png"));
        assert_eq!(pick_zip_cover([".a.jpg", "notes.txt", "dir/"]), None);
    }

    #[test]
    fn hrefs_resolve_relative_to_their_document() {
        assert_eq!(
            resolve_href("OEBPS/content.opf", "images/c.jpg"),
            "OEBPS/images/c.jpg"
        );
        assert_eq!(
            resolve_href("OEBPS/text/p1.xhtml", "../img/a%20b.png#x"),
            "OEBPS/img/a b.png"
        );
        assert_eq!(resolve_href("content.opf", "cover.jpg"), "cover.jpg");
    }

    #[test]
    fn opf_cover_variants() {
        let epub3 = r#"<package><manifest>
            <item id="c" href="img/front.jpg" media-type="image/jpeg" properties="cover-image"/>
            <item id="t" href="text/title.xhtml" media-type="application/xhtml+xml"/>
          </manifest><spine><itemref idref="t"/></spine></package>"#;
        let found = opf_cover("OEBPS/content.opf", epub3);
        assert_eq!(found.image.as_deref(), Some("OEBPS/img/front.jpg"));
        assert_eq!(found.documents, ["OEBPS/text/title.xhtml"]);

        let epub2 = r#"<package><metadata><meta name="cover" content="cov"/></metadata>
            <manifest><item id="cov" href="c.png" media-type="image/png"/></manifest></package>"#;
        assert_eq!(
            opf_cover("content.opf", epub2).image.as_deref(),
            Some("c.png")
        );

        let none = r#"<package><manifest><item id="p1" href="p1.xhtml" media-type="application/xhtml+xml"/>
            </manifest><spine><itemref idref="p1"/></spine></package>"#;
        let found = opf_cover("content.opf", none);
        assert_eq!(found.image, None);
        assert_eq!(found.documents, ["p1.xhtml"]);
        assert_eq!(
            first_image_in(
                "text/p1.xhtml",
                r#"<html><body><p>Hi&nbsp;</p><img src="../i/c.jpg"/></body></html>"#
            )
            .as_deref(),
            Some("i/c.jpg")
        );
        assert_eq!(
            first_image_in("p.xhtml", r#"<svg><image xlink:href="cover.jpeg"/></svg>"#).as_deref(),
            Some("cover.jpeg")
        );
    }

    #[test]
    fn png_predictors_round_trip() {
        // 2 rows of 2 RGB pixels: row 1 with Sub, row 2 with Up.
        let row1 = [10u8, 20, 30, 15, 25, 35];
        let row2 = [11u8, 21, 31, 16, 26, 36];
        let mut data = vec![1];
        data.extend([10, 20, 30, 5, 5, 5]);
        data.push(2);
        data.extend(row2.iter().zip(row1).map(|(b, a)| b.wrapping_sub(a)));
        let out = pdf::unpredict_png(&data, 6, 3).unwrap();
        assert_eq!(&out[..6], &row1);
        assert_eq!(&out[6..], &row2);
    }
}
