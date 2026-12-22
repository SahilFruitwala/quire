//! Images → PDF (D27): one page per image.
//!
//! JPEG is embedded as it is (`DCTDecode`); only its header is read. PNG
//! image data is passed through as `FlateDecode` with PNG predictors when
//! the PDF can describe it directly (gray, RGB or palette, not interlaced,
//! no alpha); otherwise it is decoded, and alpha becomes an `/SMask`. The
//! EXIF orientation (JPEG `APP1`, PNG `eXIf`) is applied by the drawing
//! matrix, never by re-encoding.
//!
//! BMP, GIF, TIFF and WebP (#143, D145) are read by `crate::formats`; a
//! multi-page TIFF gives one page per image.

use crate::codecs::Codecs;
use crate::document::{Document, OpenOptions};
use crate::error::{Error, ErrorKind, LimitKind, Result};
use crate::flate::{deflate_zlib, inflate_capped};
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};

/// Page size for [`images_to_pdf`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageSize {
    /// Each page is the image's own size at its resolution, plus margins.
    Image,
    /// A fixed paper size in points; the image is scaled to fit inside the
    /// margins, centred. The page is turned to landscape for landscape
    /// images (and back).
    Fit { width: f64, height: f64 },
}

/// Options for [`images_to_pdf`].
#[derive(Debug, Clone, PartialEq)]
pub struct ImagesOptions {
    pub page: PageSize,
    /// Margin on every side, in points.
    pub margin: f64,
    /// Resolution assumed for images that do not state one (pixels per inch).
    pub dpi: f64,
}

impl Default for ImagesOptions {
    fn default() -> Self {
        ImagesOptions {
            page: PageSize::Image,
            margin: 0.0,
            dpi: 96.0,
        }
    }
}

/// Largest page side written (Acrobat's limit is 14,400 pt); bigger natural
/// sizes are scaled down to fit.
const MAX_SIDE: f64 = 14_400.0;

/// An image ready to embed.
pub(crate) struct Image {
    pub(crate) dict: Dict,
    pub(crate) data: Vec<u8>,
    pub(crate) smask: Option<(Dict, Vec<u8>)>,
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) dpi: (f64, f64),
    /// EXIF orientation, 1–8.
    pub(crate) orient: u8,
}

/// Build a document with one page per image, in order.
pub fn images_to_pdf(
    images: &[&[u8]],
    opts: &ImagesOptions,
    open: OpenOptions,
) -> Result<Document> {
    let bad = |m: &str| Error::new(ErrorKind::InvalidArgument, m.to_owned());
    if !(opts.margin.is_finite() && opts.margin >= 0.0) {
        return Err(bad("margin must be a non-negative number"));
    }
    if !(opts.dpi.is_finite() && opts.dpi > 0.0) {
        return Err(bad("dpi must be a positive number"));
    }
    if let PageSize::Fit { width, height } = opts.page
        && !(width.is_finite()
            && height.is_finite()
            && width > 2.0 * opts.margin
            && height > 2.0 * opts.margin
            && width <= MAX_SIDE
            && height <= MAX_SIDE)
    {
        return Err(bad(
            "page size must be larger than the margins and at most 14400 pt",
        ));
    }
    let max = open.limits.max_stream_decoded;
    let codecs = open.codecs.clone();
    let mut out = Document::empty(open);
    let mut leaves = Vec::with_capacity(images.len());
    for (i, data) in images.iter().enumerate() {
        let n = i.saturating_add(1);
        let imgs = read_all(data, max, &codecs)
            .map_err(|e| Error::new(e.kind, format!("image {n}: {}", e.message())))?;
        for img in imgs {
            leaves.push(page(&mut out, img, opts)?);
        }
    }
    crate::merge::build_tree(&mut out, leaves)?;
    Ok(out)
}

/// Decode a JPEG (passed through) or PNG (alpha split into a soft mask).
pub(crate) fn read(data: &[u8], max: u64) -> Result<Image> {
    if data.starts_with(&[0xFF, 0xD8]) {
        jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data, max)
    } else {
        Err(not_jpeg_or_png())
    }
}

/// An image format [`image_info`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    /// D229: the formats `images_to_pdf` reads are placed too.
    Bmp,
    Gif,
    Tiff,
    Webp,
}

/// The size of an image as it is drawn (D220, D229).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    /// Width in pixels, with the orientation applied.
    pub width: u32,
    /// Height in pixels, with the orientation applied.
    pub height: u32,
    pub format: ImageFormat,
    /// EXIF orientation, 1–8; 1 when the file states none.
    pub orientation: u8,
}

/// The size, format and EXIF orientation of an image, read by the code
/// [`Document::place_image`] reads it with: a JPEG's or PNG's header only;
/// BMP, GIF, TIFF (its first page) and WebP are decoded (D229), WebP only
/// with a WebP decoder in [`Codecs::builtin`].
pub fn image_info(data: &[u8]) -> Result<ImageInfo> {
    image_info_with(data, &Codecs::builtin())
}

/// [`image_info`] with the WebP decoder in `codecs`.
pub fn image_info_with(data: &[u8], codecs: &Codecs) -> Result<ImageInfo> {
    let (w, h, orientation, format) = if data.starts_with(&[0xFF, 0xD8]) {
        let img = jpeg(data)?;
        (img.w, img.h, img.orient, ImageFormat::Jpeg)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let p = png_header(data)?;
        (p.w, p.h, p.orient, ImageFormat::Png)
    } else {
        let format = match data.first() {
            Some(b'B') => ImageFormat::Bmp,
            Some(b'G') => ImageFormat::Gif,
            Some(b'R') => ImageFormat::Webp,
            _ => ImageFormat::Tiff,
        };
        let max = crate::limits::Limits::default().max_stream_decoded;
        let img = read_first(data, max, codecs)?;
        (img.w, img.h, img.orient, format)
    };
    // Orientations 5–8 turn the picture a quarter.
    let (width, height) = if orientation >= 5 { (h, w) } else { (w, h) };
    Ok(ImageInfo {
        width,
        height,
        format,
        orientation,
    })
}

/// The first image [`read_all`] gives (D229): what `place_image` draws.
pub(crate) fn read_first(data: &[u8], max: u64, codecs: &Codecs) -> Result<Image> {
    read_all(data, max, codecs)?
        .into_iter()
        .next()
        .ok_or_else(|| syntax("image has no pages"))
}

fn not_jpeg_or_png() -> Error {
    Error::new(ErrorKind::Unsupported, "not a JPEG or PNG image")
}

/// Every image in `data`: one for JPEG, PNG, BMP, GIF (its first frame)
/// and WebP (likewise), one per page for TIFF.
pub(crate) fn read_all(data: &[u8], max: u64, codecs: &Codecs) -> Result<Vec<Image>> {
    use crate::formats::{bmp, gif, tiff, webp};
    if data.starts_with(&[0xFF, 0xD8]) || data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok(vec![read(data, max)?])
    } else if data.starts_with(b"BM") {
        Ok(vec![bmp::read(data, max)?])
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Ok(vec![gif::read(data, max)?])
    } else if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
        tiff::read(data, max)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Ok(vec![webp::read(data, max, codecs)?])
    } else {
        Err(Error::new(
            ErrorKind::Unsupported,
            "not a JPEG, PNG, BMP, GIF, TIFF or WebP image",
        ))
    }
}

/// Whether `data` starts like an image [`read_all`] knows.
pub(crate) fn is_image(data: &[u8]) -> bool {
    data.starts_with(&[0xFF, 0xD8, 0xFF])
        || data.starts_with(b"\x89PNG\r\n\x1a\n")
        || (data.starts_with(b"BM") && data.len() >= 26)
        || data.starts_with(b"GIF87a")
        || data.starts_with(b"GIF89a")
        || data.starts_with(b"II*\0")
        || data.starts_with(b"MM\0*")
        || (data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"))
}

pub(crate) fn syntax(m: &str) -> Error {
    Error::new(ErrorKind::Syntax, m.to_owned())
}

pub(crate) fn unsupported(m: &str) -> Error {
    Error::new(ErrorKind::Unsupported, m.to_owned())
}

/// `w × h` pixels of `ch` bytes each, within the decoded-stream limit.
pub(crate) fn check_size(w: u32, h: u32, ch: u64, max: u64) -> Result<(usize, usize, usize)> {
    if w == 0 || h == 0 {
        return Err(syntax("image has zero width or height"));
    }
    let n = u64::from(w)
        .checked_mul(u64::from(h))
        .and_then(|v| v.checked_mul(ch.max(1)))
        .filter(|v| *v <= max)
        .ok_or_else(|| {
            Error::limit(
                LimitKind::StreamDecoded,
                "image is larger than the decoded-stream limit",
            )
        })?;
    let n = usize::try_from(n).map_err(|_| syntax("image too large"))?;
    let wz = usize::try_from(w).map_err(|_| syntax("image too wide"))?;
    let hz = usize::try_from(h).map_err(|_| syntax("image too tall"))?;
    Ok((wz, hz, n))
}

/// An `/Indexed` colour space over `rgb` (3 bytes per entry, 1–256).
pub(crate) fn indexed(rgb: &[u8]) -> Result<Object> {
    let p = Some(rgb)
        .filter(|p| !p.is_empty() && p.len() % 3 == 0 && p.len() <= 768)
        .ok_or_else(|| syntax("palette missing or invalid"))?;
    Ok(Object::Array(vec![
        name("Indexed"),
        name("DeviceRGB"),
        int((p.len() / 3).saturating_sub(1)),
        Object::String(PdfString {
            bytes: p.to_vec(),
            hex: true,
        }),
    ]))
}

/// An image from decoded 8-bit samples in colour space `cs`; `alpha`, one
/// byte per pixel, becomes a soft mask unless it is all opaque.
pub(crate) fn from_pixels(
    w: u32,
    h: u32,
    cs: Object,
    color: &[u8],
    alpha: Option<&[u8]>,
    dpi: (f64, f64),
    orient: u8,
) -> Image {
    from_samples(w, h, 8, cs, color, alpha, dpi, orient)
}

/// As [`from_pixels`], with `bpc` bits per sample in packed rows.
#[allow(clippy::too_many_arguments)]
pub(crate) fn from_samples(
    w: u32,
    h: u32,
    bpc: u8,
    cs: Object,
    color: &[u8],
    alpha: Option<&[u8]>,
    dpi: (f64, f64),
    orient: u8,
) -> Image {
    let smask = alpha.filter(|a| a.iter().any(|v| *v != 255)).map(|a| {
        (
            image_dict(w, h, 8, name("DeviceGray"), "FlateDecode"),
            deflate_zlib(a),
        )
    });
    Image {
        dict: image_dict(w, h, bpc, cs, "FlateDecode"),
        data: deflate_zlib(color),
        smask,
        w,
        h,
        dpi,
        orient,
    }
}

pub(crate) fn be16(d: &[u8], i: usize) -> Option<u16> {
    let b = d.get(i..i.checked_add(2)?)?;
    Some(u16::from_be_bytes([*b.first()?, *b.get(1)?]))
}

pub(crate) fn be32(d: &[u8], i: usize) -> Option<u32> {
    let b = d.get(i..i.checked_add(4)?)?;
    Some(u32::from_be_bytes(b.try_into().ok()?))
}

pub(crate) fn name(s: &str) -> Object {
    Object::Name(Name::from(s))
}

pub(crate) fn int(v: impl TryInto<i64>) -> Object {
    Object::Integer(v.try_into().unwrap_or(i64::MAX))
}

pub(crate) fn image_dict(w: u32, h: u32, bpc: u8, cs: Object, filter: &str) -> Dict {
    let mut d = Dict::new();
    d.insert(Name::from("Type"), name("XObject"));
    d.insert(Name::from("Subtype"), name("Image"));
    d.insert(Name::from("Width"), int(w));
    d.insert(Name::from("Height"), int(h));
    d.insert(Name::from("ColorSpace"), cs);
    d.insert(Name::from("BitsPerComponent"), int(bpc));
    d.insert(Name::from("Filter"), name(filter));
    d
}

// ---------- JPEG ----------

pub(crate) fn jpeg(d: &[u8]) -> Result<Image> {
    let mut pos = 2usize;
    let mut sof: Option<(u8, u16, u16, u8)> = None;
    let mut dpi = (0.0, 0.0);
    let mut orient = 1u8;
    let mut adobe = false;
    loop {
        // Skip to the next marker (fill bytes allowed).
        while d.get(pos) == Some(&0xFF) && d.get(pos.saturating_add(1)) == Some(&0xFF) {
            pos = pos.saturating_add(1);
        }
        if d.get(pos) != Some(&0xFF) {
            return Err(syntax("JPEG marker expected"));
        }
        let m = *d
            .get(pos.saturating_add(1))
            .ok_or_else(|| syntax("JPEG truncated"))?;
        pos = pos.saturating_add(2);
        if m == 0x01 || (0xD0..=0xD8).contains(&m) {
            continue;
        }
        if m == 0xD9 || m == 0xDA {
            break;
        }
        let len = usize::from(be16(d, pos).ok_or_else(|| syntax("JPEG truncated"))?);
        let seg = d
            .get(pos.saturating_add(2)..pos.saturating_add(len))
            .filter(|_| len >= 2)
            .ok_or_else(|| syntax("JPEG segment truncated"))?;
        match m {
            0xC0..=0xC2 => {
                let p = *seg.first().ok_or_else(|| syntax("bad SOF"))?;
                let h = be16(seg, 1).ok_or_else(|| syntax("bad SOF"))?;
                let w = be16(seg, 3).ok_or_else(|| syntax("bad SOF"))?;
                let nc = *seg.get(5).ok_or_else(|| syntax("bad SOF"))?;
                sof = Some((p, w, h, nc));
            }
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    "lossless, hierarchical or arithmetic-coded JPEG",
                ));
            }
            0xE0 if seg.starts_with(b"JFIF\0") => {
                let unit = seg.get(7).copied().unwrap_or(0);
                let x = f64::from(be16(seg, 8).unwrap_or(0));
                let y = f64::from(be16(seg, 10).unwrap_or(0));
                dpi = match unit {
                    1 => (x, y),
                    2 => (x * 2.54, y * 2.54),
                    _ => (0.0, 0.0),
                };
            }
            0xE1 if seg.starts_with(b"Exif\0\0") => {
                orient = exif_orientation(seg.get(6..).unwrap_or(&[]));
            }
            0xEE if seg.starts_with(b"Adobe") => adobe = true,
            _ => {}
        }
        pos = pos.saturating_add(len);
    }
    let (p, w, h, nc) = sof.ok_or_else(|| syntax("JPEG has no frame header"))?;
    if p != 8 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "JPEG with 12-bit samples",
        ));
    }
    if w == 0 || h == 0 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "JPEG with zero size or DNL height",
        ));
    }
    let cs = match nc {
        1 => "DeviceGray",
        3 => "DeviceRGB",
        4 => "DeviceCMYK",
        _ => return Err(Error::new(ErrorKind::Unsupported, "JPEG component count")),
    };
    let mut dict = image_dict(u32::from(w), u32::from(h), 8, name(cs), "DCTDecode");
    if nc == 4 && adobe {
        // Adobe CMYK JPEGs store inverted samples.
        dict.insert(
            Name::from("Decode"),
            Object::Array([1, 0, 1, 0, 1, 0, 1, 0].map(Object::Integer).to_vec()),
        );
    }
    Ok(Image {
        dict,
        data: d.to_vec(),
        smask: None,
        w: u32::from(w),
        h: u32::from(h),
        dpi,
        orient,
    })
}

/// Orientation tag (0x0112) of a TIFF/EXIF block; 1 when absent or invalid.
pub(crate) fn exif_orientation(t: &[u8]) -> u8 {
    let le = match t.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return 1,
    };
    let u16_at = |i: usize| -> Option<u16> {
        let b = t.get(i..i.checked_add(2)?)?;
        let a = [*b.first()?, *b.get(1)?];
        Some(if le {
            u16::from_le_bytes(a)
        } else {
            u16::from_be_bytes(a)
        })
    };
    let u32_at = |i: usize| -> Option<u32> {
        let b: [u8; 4] = t.get(i..i.checked_add(4)?)?.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    let find = || -> Option<u8> {
        let ifd = usize::try_from(u32_at(4)?).ok()?;
        let n = usize::from(u16_at(ifd)?);
        for k in 0..n.min(512) {
            let e = ifd.checked_add(2)?.checked_add(k.checked_mul(12)?)?;
            if u16_at(e)? == 0x0112 && u16_at(e.checked_add(2)?)? == 3 {
                let v = u16_at(e.checked_add(8)?)?;
                return u8::try_from(v).ok().filter(|v| (1..=8).contains(v));
            }
        }
        None
    };
    find().unwrap_or(1)
}

// ---------- PNG ----------

/// What a PNG's chunks say, read without decoding its pixels.
struct PngHeader<'a> {
    w: u32,
    h: u32,
    bd: u8,
    ct: u8,
    interlace: u8,
    channels: u8,
    plte: Option<&'a [u8]>,
    trns: Option<&'a [u8]>,
    dpi: (f64, f64),
    orient: u8,
    /// The `IDAT` chunks' data, in order.
    idat: Vec<&'a [u8]>,
}

fn png_header(d: &[u8]) -> Result<PngHeader<'_>> {
    let mut pos = 8usize;
    let mut ihdr: Option<(u32, u32, u8, u8, u8)> = None;
    let mut plte: Option<&[u8]> = None;
    let mut trns: Option<&[u8]> = None;
    let mut dpi = (0.0, 0.0);
    let mut orient = 1u8;
    let mut idat = Vec::new();
    loop {
        let len = usize::try_from(be32(d, pos).ok_or_else(|| syntax("PNG truncated"))?)
            .map_err(|_| syntax("PNG chunk too large"))?;
        let kind = d
            .get(pos.saturating_add(4)..pos.saturating_add(8))
            .ok_or_else(|| syntax("PNG truncated"))?;
        let start = pos.saturating_add(8);
        let body = d
            .get(start..start.saturating_add(len))
            .ok_or_else(|| syntax("PNG chunk truncated"))?;
        match kind {
            b"IHDR" => {
                let w = be32(body, 0).ok_or_else(|| syntax("bad IHDR"))?;
                let h = be32(body, 4).ok_or_else(|| syntax("bad IHDR"))?;
                let g = |i| body.get(i).copied().ok_or_else(|| syntax("bad IHDR"));
                ihdr = Some((w, h, g(8)?, g(9)?, g(12)?));
                if g(10)? != 0 || g(11)? != 0 {
                    return Err(Error::new(
                        ErrorKind::Unsupported,
                        "PNG compression or filter method",
                    ));
                }
            }
            b"PLTE" => plte = Some(body),
            b"tRNS" => trns = Some(body),
            b"pHYs" if body.get(8) == Some(&1) => {
                let m = |i| f64::from(be32(body, i).unwrap_or(0)) * 0.0254;
                dpi = (m(0), m(4));
            }
            b"eXIf" => orient = exif_orientation(body),
            b"IDAT" => idat.push(body),
            b"IEND" => break,
            _ => {}
        }
        pos = start.saturating_add(len).saturating_add(4);
    }
    let (w, h, bd, ct, interlace) = ihdr.ok_or_else(|| syntax("PNG has no IHDR"))?;
    let channels: u8 = match (ct, bd) {
        (0, 1 | 2 | 4 | 8 | 16) => 1,
        (2, 8 | 16) => 3,
        (3, 1 | 2 | 4 | 8) => 1,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "PNG colour type / bit depth",
            ));
        }
    };
    if w == 0 || h == 0 || interlace > 1 {
        return Err(syntax("bad PNG size or interlace method"));
    }
    if ct == 3 {
        palette(plte)?;
    }
    Ok(PngHeader {
        w,
        h,
        bd,
        ct,
        interlace,
        channels,
        plte,
        trns,
        dpi,
        orient,
        idat,
    })
}

/// The `/Indexed` colour space of a PNG's `PLTE`.
fn palette(plte: Option<&[u8]>) -> Result<Object> {
    indexed(plte.unwrap_or(&[])).map_err(|_| syntax("PNG palette missing or invalid"))
}

fn png(d: &[u8], max: u64) -> Result<Image> {
    let PngHeader {
        w,
        h,
        bd,
        ct,
        interlace,
        channels,
        plte,
        trns,
        dpi,
        orient,
        idat,
    } = png_header(d)?;
    let idat = idat.concat();
    u64::from(w)
        .checked_mul(u64::from(h))
        .and_then(|v| v.checked_mul(u64::from(channels)))
        .and_then(|v| v.checked_mul(if bd == 16 { 2 } else { 1 }))
        .filter(|v| *v <= max)
        .ok_or_else(|| {
            Error::limit(
                LimitKind::StreamDecoded,
                "image is larger than the decoded-stream limit",
            )
        })?;
    let bits = u64::from(channels).saturating_mul(u64::from(bd));
    let row = |pw: u64| pw.saturating_mul(bits).div_ceil(8);
    let passes: &[(u32, u32, u32, u32)] = if interlace == 1 {
        &[
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ]
    } else {
        &[(0, 0, 1, 1)]
    };
    let dims = |(x0, y0, dx, dy): (u32, u32, u32, u32)| -> (u64, u64) {
        let n = |size: u32, o: u32, s: u32| u64::from(size.saturating_sub(o).div_ceil(s));
        (n(w, x0, dx), n(h, y0, dy))
    };
    let expected: u64 = passes
        .iter()
        .map(|p| {
            let (pw, ph) = dims(*p);
            if pw == 0 || ph == 0 {
                0
            } else {
                ph.saturating_mul(row(pw).saturating_add(1))
            }
        })
        .sum();
    let cap = usize::try_from(expected).unwrap_or(usize::MAX);
    let (raw, _) = inflate_capped(&idat, cap.saturating_add(1));
    if raw.len() < cap {
        return Err(syntax("PNG image data is truncated or corrupt"));
    }

    // Pass-through: the PDF Flate predictor reads PNG rows directly.
    let key_mask = |t: &[u8]| -> Object {
        let v: Vec<Object> = t
            .as_chunks::<2>()
            .0
            .iter()
            .take(usize::from(channels))
            .flat_map(|c| {
                let x = int(u16::from_be_bytes([
                    c.first().copied().unwrap_or(0),
                    c.get(1).copied().unwrap_or(0),
                ]));
                [x.clone(), x]
            })
            .collect();
        Object::Array(v)
    };
    if interlace == 0 && matches!(ct, 0 | 2 | 3) && !(ct == 3 && trns.is_some()) {
        let cs = match ct {
            0 => name("DeviceGray"),
            2 => name("DeviceRGB"),
            _ => palette(plte)?,
        };
        let mut dict = image_dict(w, h, bd, cs, "FlateDecode");
        let mut parms = Dict::new();
        parms.insert(Name::from("Predictor"), int(15));
        parms.insert(Name::from("Colors"), int(channels));
        parms.insert(Name::from("BitsPerComponent"), int(bd));
        parms.insert(Name::from("Columns"), int(w));
        dict.insert(Name::from("DecodeParms"), Object::Dict(parms));
        if let Some(t) = trns {
            dict.insert(Name::from("Mask"), key_mask(t));
        }
        return Ok(Image {
            dict,
            data: idat,
            smask: None,
            w,
            h,
            dpi,
            orient,
        });
    }

    // Decode: 8-bit samples (16-bit keeps the high byte), alpha split off.
    let wz = usize::try_from(w).map_err(|_| syntax("PNG too wide"))?;
    let hz = usize::try_from(h).map_err(|_| syntax("PNG too tall"))?;
    let color_ch: usize = match ct {
        2 | 6 => 3,
        _ => 1,
    };
    let npx = wz.checked_mul(hz).ok_or_else(|| syntax("PNG too large"))?;
    let mut color = vec![
        0u8;
        npx.checked_mul(color_ch)
            .ok_or_else(|| syntax("PNG too large"))?
    ];
    let mut alpha = vec![255u8; npx];
    let alphas: Vec<u8> = match (ct, trns) {
        (3, Some(t)) => t.to_vec(),
        _ => Vec::new(),
    };
    let key: Option<Vec<u16>> = match (ct, trns) {
        (0 | 2, Some(t)) => Some(
            t.as_chunks::<2>()
                .0
                .iter()
                .take(usize::from(channels))
                .map(|c| {
                    u16::from_be_bytes([
                        c.first().copied().unwrap_or(0),
                        c.get(1).copied().unwrap_or(0),
                    ])
                })
                .collect(),
        ),
        _ => None,
    };
    let bpp = usize::try_from(bits.div_ceil(8)).unwrap_or(1).max(1);
    let maxv: u32 = (1u32 << bd).saturating_sub(1);
    let mut at = 0usize;
    for p in passes {
        let (pw, ph) = dims(*p);
        if pw == 0 || ph == 0 {
            continue;
        }
        let rb = usize::try_from(row(pw)).map_err(|_| syntax("PNG too large"))?;
        let mut prev = vec![0u8; rb];
        let (x0, y0, dx, dy) = *p;
        for j in 0..ph {
            let f = *raw.get(at).ok_or_else(|| syntax("PNG truncated"))?;
            let start = at.saturating_add(1);
            let mut cur = raw
                .get(start..start.saturating_add(rb))
                .ok_or_else(|| syntax("PNG truncated"))?
                .to_vec();
            at = start.saturating_add(rb);
            unfilter(f, &mut cur, &prev, bpp)?;
            let y = u64::from(y0).saturating_add(j.saturating_mul(u64::from(dy)));
            for i in 0..pw {
                let x = u64::from(x0).saturating_add(i.saturating_mul(u64::from(dx)));
                let px = usize::try_from(y.saturating_mul(u64::from(w)).saturating_add(x))
                    .unwrap_or(usize::MAX);
                let iu = usize::try_from(i).unwrap_or(usize::MAX);
                let sample = |ch: usize| -> u32 {
                    let idx = iu.saturating_mul(usize::from(channels)).saturating_add(ch);
                    match bd {
                        16 => {
                            let b = idx.saturating_mul(2);
                            u32::from(cur.get(b).copied().unwrap_or(0)) << 8
                                | u32::from(cur.get(b.saturating_add(1)).copied().unwrap_or(0))
                        }
                        8 => u32::from(cur.get(idx).copied().unwrap_or(0)),
                        _ => {
                            let bit = idx.saturating_mul(usize::from(bd));
                            let byte = cur.get(bit / 8).copied().unwrap_or(0);
                            let shift = 8usize
                                .saturating_sub(usize::from(bd))
                                .saturating_sub(bit % 8);
                            (u32::from(byte) >> shift) & maxv
                        }
                    }
                };
                let to8 = |v: u32| -> u8 {
                    if bd == 16 {
                        u8::try_from(v >> 8).unwrap_or(255)
                    } else {
                        u8::try_from(v.saturating_mul(255).checked_div(maxv).unwrap_or(0))
                            .unwrap_or(255)
                    }
                };
                let raw_color: Vec<u32> = (0..color_ch).map(sample).collect();
                for (c, v) in raw_color.iter().enumerate() {
                    let out = if ct == 3 {
                        u8::try_from(*v).unwrap_or(0)
                    } else {
                        to8(*v)
                    };
                    if let Some(s) = color.get_mut(px.saturating_mul(color_ch).saturating_add(c)) {
                        *s = out;
                    }
                }
                let a = match ct {
                    4 => to8(sample(1)),
                    6 => to8(sample(3)),
                    3 => usize::try_from(raw_color.first().copied().unwrap_or(0))
                        .ok()
                        .and_then(|k| alphas.get(k).copied())
                        .unwrap_or(255),
                    _ => match &key {
                        Some(k) if raw_color.iter().zip(k).all(|(v, k)| *v == u32::from(*k)) => 0,
                        _ => 255,
                    },
                };
                if let Some(s) = alpha.get_mut(px) {
                    *s = a;
                }
            }
            prev = cur;
        }
    }
    let cs = match ct {
        3 => palette(plte)?,
        2 | 6 => name("DeviceRGB"),
        _ => name("DeviceGray"),
    };
    let dict = image_dict(w, h, 8, cs, "FlateDecode");
    let smask = alpha.iter().any(|a| *a != 255).then(|| {
        (
            image_dict(w, h, 8, name("DeviceGray"), "FlateDecode"),
            deflate_zlib(&alpha),
        )
    });
    Ok(Image {
        dict,
        data: deflate_zlib(&color),
        smask,
        w,
        h,
        dpi,
        orient,
    })
}

/// Undo one PNG row filter in place.
fn unfilter(f: u8, cur: &mut [u8], prev: &[u8], bpp: usize) -> Result<()> {
    let n = cur.len();
    for i in 0..n {
        let a = if i >= bpp {
            cur.get(i.saturating_sub(bpp)).copied().unwrap_or(0)
        } else {
            0
        };
        let b = prev.get(i).copied().unwrap_or(0);
        let c = if i >= bpp {
            prev.get(i.saturating_sub(bpp)).copied().unwrap_or(0)
        } else {
            0
        };
        let pred = match f {
            0 => 0,
            1 => a,
            2 => b,
            3 => u8::try_from((u16::from(a).saturating_add(u16::from(b))) / 2).unwrap_or(0),
            4 => {
                let p = i16::from(a)
                    .saturating_add(i16::from(b))
                    .saturating_sub(i16::from(c));
                let pa = p.saturating_sub(i16::from(a)).abs();
                let pb = p.saturating_sub(i16::from(b)).abs();
                let pc = p.saturating_sub(i16::from(c)).abs();
                if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                }
            }
            _ => return Err(syntax("bad PNG row filter")),
        };
        if let Some(x) = cur.get_mut(i) {
            *x = x.wrapping_add(pred);
        }
    }
    Ok(())
}

// ---------- pages ----------

/// Number for a content stream: up to 4 decimals, trailing zeros trimmed.
fn num(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

pub(crate) fn stream(dict: Dict, bytes: Vec<u8>) -> Object {
    Object::Stream(Box::new(Stream {
        dict,
        data: StreamData::Owned {
            bytes,
            encoded: true,
        },
    }))
}

pub(crate) fn page(out: &mut Document, img: Image, opts: &ImagesOptions) -> Result<(ObjId, Dict)> {
    let dpi = |v: f64| {
        if v.is_finite() && v > 1.0 {
            v
        } else {
            opts.dpi
        }
    };
    let (mut dx, mut dy) = (dpi(img.dpi.0), dpi(img.dpi.1));
    let (mut pw_px, mut ph_px) = (f64::from(img.w), f64::from(img.h));
    if img.orient >= 5 {
        std::mem::swap(&mut pw_px, &mut ph_px);
        std::mem::swap(&mut dx, &mut dy);
    }
    let (iw, ih) = (pw_px / dx * 72.0, ph_px / dy * 72.0);
    let m = opts.margin;
    let (page_w, page_h, w, h) = match opts.page {
        PageSize::Image => {
            let s = ((MAX_SIDE - 2.0 * m) / iw)
                .min((MAX_SIDE - 2.0 * m) / ih)
                .min(1.0);
            let (w, h) = (iw * s, ih * s);
            (w + 2.0 * m, h + 2.0 * m, w, h)
        }
        PageSize::Fit { width, height } => {
            let (pw, ph) = if (iw > ih) != (width > height) && iw != ih && width != height {
                (height, width)
            } else {
                (width, height)
            };
            let s = ((pw - 2.0 * m) / iw).min((ph - 2.0 * m) / ih);
            (pw, ph, iw * s, ih * s)
        }
    };
    let (ox, oy) = ((page_w - w) / 2.0, (page_h - h) / 2.0);
    // Map the image's unit square onto the w × h box, applying orientation.
    let [a, b, c, d, e, f] = match img.orient {
        2 => [-w, 0.0, 0.0, h, w, 0.0],
        3 => [-w, 0.0, 0.0, -h, w, h],
        4 => [w, 0.0, 0.0, -h, 0.0, h],
        5 => [0.0, -h, -w, 0.0, w, h],
        6 => [0.0, -h, w, 0.0, 0.0, h],
        7 => [0.0, h, w, 0.0, 0.0, 0.0],
        8 => [0.0, h, -w, 0.0, w, 0.0],
        _ => [w, 0.0, 0.0, h, 0.0, 0.0],
    };
    let content = format!(
        "q {} {} {} {} {} {} cm /Im0 Do Q",
        num(a),
        num(b),
        num(c),
        num(d),
        num(e + ox),
        num(f + oy)
    );
    let mut dict = img.dict;
    if let Some((sd, sdata)) = img.smask {
        let s = out.add(stream(sd, sdata))?;
        dict.insert(Name::from("SMask"), Object::Ref(s));
    }
    let im = out.add(stream(dict, img.data))?;
    let contents = out.add(Object::Stream(Box::new(Stream {
        dict: Dict::new(),
        data: StreamData::Owned {
            bytes: content.into_bytes(),
            encoded: false,
        },
    })))?;
    let mut xobj = Dict::new();
    xobj.insert(Name::from("Im0"), Object::Ref(im));
    let mut res = Dict::new();
    res.insert(Name::from("XObject"), Object::Dict(xobj));
    let mut pd = Dict::new();
    pd.insert(Name::from("Type"), name("Page"));
    let real = |v: f64| Object::Real((v * 1000.0).round() / 1000.0);
    pd.insert(
        Name::from("MediaBox"),
        Object::Array(vec![int(0), int(0), real(page_w), real(page_h)]),
    );
    pd.insert(Name::from("Resources"), Object::Dict(res));
    pd.insert(Name::from("Contents"), Object::Ref(contents));
    let id = out.add(Object::Null)?;
    Ok((id, pd))
}
