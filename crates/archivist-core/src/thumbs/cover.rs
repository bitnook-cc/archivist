//! Finding and decoding the cover image of a file: the first page of a comic archive
//! (CBZ, CBR or CB7, by the container it really is), the OPF cover of an EPUB. PDF
//! covers are drawn by the PDF helper process ([`super::render`]), never parsed here.
//!
//! Every reader is bounded: archive entries larger than [`MAX_ENTRY_BYTES`] are not read,
//! and decoding stops at [`MAX_DECODE_BYTES`] of pixels.

use crate::extract::{
    archive::{self, Container},
    xml, ByteBudget, Permit, ReadError, COMIC_7Z, COMIC_RAR, COMIC_ZIP, RAR, SEVEN_Z,
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

/// Largest compressed image read out of an archive.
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
    /// A video: a picture beside it ([`crate::video::pictures`]). The video itself is
    /// never opened.
    Video,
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
        _ if path.to_str().is_some_and(crate::video::is_video) => Kind::Video,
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
        // Drawn by the PDF helper process (`thumbs::render`); never parsed here.
        Kind::Pdf => Ok(None),
        Kind::Image => Ok(Some(image_file(path, budget)?)),
        Kind::Video => Ok(video_picture(path, budget)),
        Kind::Unsupported => Ok(None),
    }
}

fn image_file(path: &Path, budget: Option<&ByteBudget>) -> Result<DynamicImage, ReadError> {
    let size = std::fs::metadata(path)?.len();
    if size > MAX_ENTRY_BYTES {
        return Err(format!("image larger than {MAX_ENTRY_BYTES} bytes").into());
    }
    let _permit = budget.map(|b| b.acquire(size));
    let bytes = std::fs::read(path)?;
    Ok(decode(&bytes, None)?)
}

/// The best picture beside the video at `path` that can be read. An online-only one is
/// passed over, never downloaded.
fn video_picture(path: &Path, budget: Option<&ByteBudget>) -> Option<DynamicImage> {
    let dir = path.parent()?;
    let name = path.file_name()?.to_str()?;
    let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let list = |rel: &str| -> Vec<String> {
        std::fs::read_dir(dir.join(rel))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    };
    crate::video::pictures(name, folder, &list)
        .into_iter()
        .map(|rel| dir.join(rel))
        .filter(|p| crate::cloud::open_local(p).is_ok())
        .find_map(|p| image_file(&p, budget).ok())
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
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    if w > MAX_SIDE || h > MAX_SIDE || decoder.total_bytes() > MAX_DECODE_BYTES {
        return Err(format!("image of {w}×{h} pixels is too large"));
    }
    // Phone photos and scans are often stored sideways with an EXIF orientation.
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    image.apply_orientation(orientation);
    Ok(image)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exif_orientation_is_applied() {
        // Review X7: a 40×20 JPEG whose EXIF says "rotate 90°" is a 20×40 cover.
        let mut jpeg = Vec::new();
        image::RgbImage::from_pixel(40, 20, image::Rgb([9, 9, 9]))
            .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
            .unwrap();
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
        exif.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]); // Orientation = 6
        exif.extend([0, 0, 0, 0]); // no next IFD
        let mut with_exif = jpeg[..2].to_vec(); // SOI
        with_exif.extend([0xFF, 0xE1]);
        with_exif.extend(((exif.len() + 2) as u16).to_be_bytes());
        with_exif.extend(&exif);
        with_exif.extend(&jpeg[2..]);
        let plain = decode(&jpeg, None).unwrap();
        assert_eq!((plain.width(), plain.height()), (40, 20));
        let turned = decode(&with_exif, None).unwrap();
        assert_eq!((turned.width(), turned.height()), (20, 40));
    }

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
}
