//! Listing and extracting images and fonts (D296).

use std::fmt::Write as _;

use quire_pdf::{ExtractImageOptions, ImageFile, ObjId};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, doc_ref, guard, json_str, out_ptr, page_index,
    read_options,
};

/// `QuireExtractedImage::format`: a JPEG file, as stored in the PDF.
pub const QUIRE_IMAGE_FILE_JPEG: u32 = 0;
/// A JPEG 2000 (JP2) file, as stored.
pub const QUIRE_IMAGE_FILE_JP2: u32 = 1;
/// A bare JPEG 2000 codestream, as stored.
pub const QUIRE_IMAGE_FILE_J2K: u32 = 2;
/// A PNG of the image's samples.
pub const QUIRE_IMAGE_FILE_PNG: u32 = 3;

/// Options for `quire_extract_image`. Fill with
/// `quire_extract_image_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireExtractImageOptions {
    /// `sizeof(QuireExtractImageOptions)`, set by
    /// `quire_extract_image_options_init`.
    pub struct_size: usize,
    /// Give a PNG even where the stored file would do. Default false.
    pub png: bool,
    /// Most bytes the decoded pixels may take, at 4 a pixel; an image over
    /// it is refused, not scaled down. Default 256 MiB.
    pub max_bytes: usize,
}

impl Default for QuireExtractImageOptions {
    fn default() -> Self {
        let o = ExtractImageOptions::default();
        QuireExtractImageOptions {
            struct_size: size_of::<QuireExtractImageOptions>(),
            png: o.png,
            max_bytes: o.max_bytes,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_extract_image_options_init(opts: *mut QuireExtractImageOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireExtractImageOptions::default();
    }
}

/// An image as a file, from `quire_extract_image`. Release both buffers
/// with `quire_buffer_free`.
#[repr(C)]
#[derive(Debug)]
pub struct QuireExtractedImage {
    /// The file.
    pub data: QuireBuffer,
    /// A `QUIRE_IMAGE_FILE_*` value.
    pub format: u32,
    pub width: u32,
    pub height: u32,
    /// What was wrong with the image, as UTF-8 JSON: `[{"code", "msg"}]`.
    pub warnings: QuireBuffer,
}

/// A font program, from `quire_extract_font`. Release the three buffers
/// with `quire_buffer_free`.
#[repr(C)]
#[derive(Debug)]
pub struct QuireExtractedFont {
    /// The program's file.
    pub data: QuireBuffer,
    /// The font's name, UTF-8; empty when a program stream was asked for.
    pub name: QuireBuffer,
    /// The file extension: `pfb`, `ttf`, `otf`, `ttc` or `cff`.
    pub ext: QuireBuffer,
}

/// `page` 0 is every page.
fn page_or_all(page: u32) -> Result<Option<usize>> {
    match page {
        0 => Ok(None),
        p => page_index(p).map(Some),
    }
}

fn object(num: u32, generation: u32) -> Result<ObjId> {
    let generation = u16::try_from(generation).map_err(|_| bad("generation out of range"))?;
    Ok(ObjId::new(num, generation))
}

/// `[num, gen]`, or `null`.
fn json_ref(s: &mut String, id: Option<ObjId>) {
    match id {
        Some(id) => {
            let _ = write!(s, "[{},{}]", id.num, id.generation);
        }
        None => s.push_str("null"),
    }
}

fn json_opt(s: &mut String, v: Option<&str>) {
    match v {
        Some(v) => json_str(s, v),
        None => s.push_str("null"),
    }
}

/// `pages`, 1-based.
fn json_pages(s: &mut String, pages: &[usize]) {
    s.push_str(",\"pages\":[");
    for (i, p) in pages.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(s, "{}", p.saturating_add(1));
    }
    s.push(']');
}

/// The image XObjects the resources of page `page` lead to, or of every
/// page and the AcroForm's `/DR` when `page` is 0, as a UTF-8 JSON array of
/// `{"num", "gen", "width", "height", "bitsPerComponent", "colorSpace",
/// "filter", "stencil", "mask", "pages"}`, in the order first met, as the
/// JS `images` lists them. `bitsPerComponent`, `colorSpace` and `filter`
/// may be null; `mask` is `[num, gen]` or null; `pages` is 1-based.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_images_json(
    doc: *const QuireDoc,
    page: u32,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut s = String::from("[");
        for (i, e) in d.doc.images(page_or_all(page)?)?.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                "{{\"num\":{},\"gen\":{},\"width\":{},\"height\":{},\"bitsPerComponent\":",
                e.id.num, e.id.generation, e.width, e.height
            );
            match e.bits_per_component {
                Some(b) => {
                    let _ = write!(s, "{b}");
                }
                None => s.push_str("null"),
            }
            s.push_str(",\"colorSpace\":");
            json_opt(&mut s, e.color_space.as_deref());
            s.push_str(",\"filter\":");
            json_opt(&mut s, e.filter.as_deref());
            let _ = write!(s, ",\"stencil\":{},\"mask\":", e.stencil);
            json_ref(&mut s, e.mask);
            json_pages(&mut s, &e.pages);
            s.push('}');
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// The fonts the resources of page `page` lead to, or of every page and the
/// AcroForm's `/DR` when `page` is 0, as a UTF-8 JSON array of `{"num",
/// "gen", "name", "subset", "type", "encoding", "format", "file",
/// "pages"}`, as the JS `fonts` lists them. `num` and `gen` are null for a
/// font dictionary written directly in the resources; `encoding`, `format`
/// (`"pfb"`, `"ttf"`, `"otf"`, `"cff"`) and `file` (`[num, gen]`) are null
/// where absent; `pages` is 1-based.
///
/// # Safety
/// As `quire_images_json`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_fonts_json(
    doc: *const QuireDoc,
    page: u32,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut s = String::from("[");
        for (i, f) in d.doc.fonts(page_or_all(page)?)?.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            match f.id {
                Some(id) => {
                    let _ = write!(s, "{{\"num\":{},\"gen\":{}", id.num, id.generation);
                }
                None => s.push_str("{\"num\":null,\"gen\":null"),
            }
            s.push_str(",\"name\":");
            json_str(&mut s, &f.name);
            let _ = write!(s, ",\"subset\":{},\"type\":", f.subset);
            json_str(&mut s, &f.font_type);
            s.push_str(",\"encoding\":");
            json_opt(&mut s, f.encoding.as_deref());
            s.push_str(",\"format\":");
            json_opt(&mut s, f.format.map(|f| f.as_str()));
            s.push_str(",\"file\":");
            json_ref(&mut s, f.file);
            json_pages(&mut s, &f.pages);
            s.push('}');
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// Image XObject `num generation` as a file: the stored JPEG or JPEG 2000
/// data when that alone shows the picture, else a PNG, as the JS
/// `extractImage`. `opts` may be NULL for the defaults. On failure `*out`
/// is all zero.
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or a struct filled by
/// `quire_extract_image_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_extract_image(
    doc: *const QuireDoc,
    num: u32,
    generation: u32,
    opts: *const QuireExtractImageOptions,
    out: *mut QuireExtractedImage,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireExtractedImage {
            data: QuireBuffer::EMPTY,
            format: 0,
            width: 0,
            height: 0,
            warnings: QuireBuffer::EMPTY,
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireExtractImageOptions::default()) }?;
        let options = ExtractImageOptions {
            png: o.png,
            max_bytes: o.max_bytes,
            ..ExtractImageOptions::default()
        };
        let image = d.doc.extract_image(object(num, generation)?, &options)?;
        let mut s = String::from("[");
        for (i, w) in image.warnings.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"code\":");
            json_str(&mut s, w.code);
            s.push_str(",\"msg\":");
            json_str(&mut s, &w.message);
            s.push('}');
        }
        s.push(']');
        *out = QuireExtractedImage {
            data: QuireBuffer::from_vec(image.data),
            format: match image.format {
                ImageFile::Jpeg => QUIRE_IMAGE_FILE_JPEG,
                ImageFile::Jp2 => QUIRE_IMAGE_FILE_JP2,
                ImageFile::J2k => QUIRE_IMAGE_FILE_J2K,
                ImageFile::Png => QUIRE_IMAGE_FILE_PNG,
            },
            width: image.width,
            height: image.height,
            warnings: QuireBuffer::from_vec(s.into_bytes()),
        };
        Ok(())
    })
}

/// The program of an embedded font, as the JS `extractFont`: `num
/// generation` is a font dictionary, or a font program stream (an entry's
/// `file` in `quire_fonts_json`), which is the way to a font written
/// directly in the resources. Type 1 programs are returned as PFB files.
/// On failure `*out` is all zero.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_extract_font(
    doc: *const QuireDoc,
    num: u32,
    generation: u32,
    out: *mut QuireExtractedFont,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireExtractedFont {
            data: QuireBuffer::EMPTY,
            name: QuireBuffer::EMPTY,
            ext: QuireBuffer::EMPTY,
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let font = d.doc.extract_font(object(num, generation)?)?;
        *out = QuireExtractedFont {
            data: QuireBuffer::from_vec(font.data),
            name: QuireBuffer::from_vec(font.name.into_bytes()),
            ext: QuireBuffer::from_vec(font.ext.as_bytes().to_vec()),
        };
        Ok(())
    })
}
