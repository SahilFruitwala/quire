//! Opening with options (D151): strict mode, limits, format.

use std::ffi::c_char;
use std::ptr;

use quire_pdf::formats::{self, Format};
use quire_pdf::{Document, ImagesOptions, Limits, OpenOptions, PageSize};

use crate::{QuireDoc, QuireStatus, Result, bad, bytes, guard, opt_str, out_ptr, read_options};

/// `QuireOpenOptions::format`: detect the format from the bytes.
pub const QUIRE_FORMAT_AUTO: u32 = 0;
/// Open as a PDF whatever the bytes look like.
pub const QUIRE_FORMAT_PDF: u32 = 1;
/// A ZIP archive of images (comic book, CBZ).
pub const QUIRE_FORMAT_CBZ: u32 = 2;
/// A TAR archive of images (comic book, CBT).
pub const QUIRE_FORMAT_CBT: u32 = 3;
/// A single image file (a TIFF may hold several pages).
pub const QUIRE_FORMAT_IMAGE: u32 = 4;

/// Options for `quire_open_with`. Fill with `quire_open_options_init`,
/// which sets the default limits, then change fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireOpenOptions {
    /// `sizeof(QuireOpenOptions)`, set by `quire_open_options_init`.
    pub struct_size: usize,
    /// Fail on the first problem a lenient read would repair, with the
    /// warning's code as the error code (D17). Default false.
    pub strict: bool,
    /// A `QUIRE_FORMAT_*` value. Default `QUIRE_FORMAT_AUTO`.
    pub format: u32,
    /// The user or owner password of an encrypted PDF (UTF-8), or NULL
    /// to try the empty password. Default NULL.
    pub password: *const c_char,
    /// The resource limits (D14). `quire_open_options_init` sets the
    /// engine's defaults; raise or lower them from there.
    pub max_file_size: u64,
    pub max_objects: u64,
    pub max_decoded_per_stream: u64,
    pub max_decoded_per_document: u64,
    pub max_nesting_depth: u32,
    pub max_ref_chain_depth: u32,
    pub max_xref_sections: u32,
    pub max_warnings_per_code: u64,
}

impl Default for QuireOpenOptions {
    fn default() -> Self {
        let l = Limits::default();
        QuireOpenOptions {
            struct_size: size_of::<QuireOpenOptions>(),
            strict: false,
            format: QUIRE_FORMAT_AUTO,
            password: ptr::null(),
            max_file_size: l.max_file_size,
            max_objects: l.max_objects,
            max_decoded_per_stream: l.max_stream_decoded,
            max_decoded_per_document: l.max_total_decoded,
            max_nesting_depth: l.max_nesting_depth,
            max_ref_chain_depth: l.max_resolve_depth,
            max_xref_sections: l.max_xref_sections,
            max_warnings_per_code: u64::try_from(l.max_warnings_per_code).unwrap_or(u64::MAX),
        }
    }
}

/// Fill `opts` with the defaults (the engine's limits included) and its
/// `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_open_options_init(opts: *mut QuireOpenOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireOpenOptions::default();
    }
}

impl QuireOpenOptions {
    /// # Safety
    /// `password` is NULL or a NUL-terminated string.
    unsafe fn engine(&self) -> Result<(OpenOptions, Option<Format>)> {
        let format = match self.format {
            QUIRE_FORMAT_AUTO => None,
            QUIRE_FORMAT_PDF => Some(Format::Pdf),
            QUIRE_FORMAT_CBZ => Some(Format::Zip),
            QUIRE_FORMAT_CBT => Some(Format::Tar),
            QUIRE_FORMAT_IMAGE => Some(Format::Image),
            _ => return Err(bad("format is a QUIRE_FORMAT_* value")),
        };
        let limits = Limits {
            max_file_size: self.max_file_size,
            max_objects: self.max_objects,
            max_stream_decoded: self.max_decoded_per_stream,
            max_total_decoded: self.max_decoded_per_document,
            max_work: Limits::default().max_work,
            max_nesting_depth: self.max_nesting_depth,
            max_resolve_depth: self.max_ref_chain_depth,
            max_xref_sections: self.max_xref_sections,
            max_warnings_per_code: usize::try_from(self.max_warnings_per_code)
                .unwrap_or(usize::MAX),
        };
        let opts = OpenOptions {
            strict: self.strict,
            limits,
            // SAFETY: per this function's contract.
            password: unsafe { opt_str(self.password, "password") }?,
            ..OpenOptions::default()
        };
        Ok((opts, format))
    }
}

/// `quire_open` with options: strict mode, limits and a format to open
/// the bytes as. `opts` may be NULL for the defaults, which is
/// `quire_open` with no password.
///
/// # Safety
/// `data` is valid for `len` bytes; `opts` is NULL or a struct filled by
/// `quire_open_options_init` whose `password` is NULL or a NUL-terminated
/// string; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_open_with(
    data: *const u8,
    len: usize,
    opts: *const QuireOpenOptions,
    out: *mut *mut QuireDoc,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = ptr::null_mut();
        // SAFETY: per this function's contract.
        let data = unsafe { bytes(data, len) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireOpenOptions::default()) }?;
        // SAFETY: `password` is NULL or a string, per the contract.
        let (opts, format) = unsafe { o.engine() }?;
        let doc = match format {
            None => formats::open(data.to_vec(), opts),
            Some(Format::Pdf) => Document::open(data.to_vec(), opts),
            Some(f) => formats::open_as(data, f, opts),
        }?;
        *out = QuireDoc::new(doc, Vec::new());
        Ok(())
    })
}

/// One image passed to `quire_from_images`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireImageInput {
    pub data: *const u8,
    pub len: usize,
}

/// Options for `quire_from_images`. Fill with `quire_images_options_init`,
/// then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireImagesOptions {
    /// `sizeof(QuireImagesOptions)`, set by `quire_images_options_init`.
    pub struct_size: usize,
    /// Paper width and height in points; both 0 sizes each page to its
    /// image (D27). Default 0, 0.
    pub page_width: f64,
    pub page_height: f64,
    /// Margin in points when fitting images onto a fixed page size.
    /// Default 0.
    pub margin: f64,
    /// Default resolution (dpi) when an image has no resolution metadata.
    /// Default 72.
    pub dpi: f64,
}

impl Default for QuireImagesOptions {
    fn default() -> Self {
        let o = ImagesOptions::default();
        QuireImagesOptions {
            struct_size: size_of::<QuireImagesOptions>(),
            page_width: 0.0,
            page_height: 0.0,
            margin: o.margin,
            dpi: o.dpi,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_images_options_init(opts: *mut QuireImagesOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireImagesOptions::default();
    }
}

/// Build a new PDF with one page per image from `images[0..count]` (JPEG,
/// PNG, WebP, GIF, BMP, TIFF) (D27). `opts` and `open_opts` may be NULL for
/// the defaults. On success `*out` is a new handle.
///
/// # Safety
/// `images` is valid for `count` structs, each with `data` valid for `len`
/// bytes; `opts` is NULL or filled by `quire_images_options_init`;
/// `open_opts` is NULL or filled by `quire_open_options_init`; `out` is
/// valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_from_images(
    images: *const QuireImageInput,
    count: usize,
    opts: *const QuireImagesOptions,
    open_opts: *const QuireOpenOptions,
    out: *mut *mut QuireDoc,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = ptr::null_mut();
        if count == 0 {
            return Err(bad("no images"));
        }
        if images.is_null() {
            return Err(bad("images is NULL"));
        }
        // SAFETY: non-null and valid for `count` structs per the contract.
        let inputs = unsafe { std::slice::from_raw_parts(images, count) };
        let mut slices = Vec::with_capacity(count);
        for item in inputs {
            // SAFETY: per the contract.
            slices.push(unsafe { bytes(item.data, item.len) }?);
        }
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireImagesOptions::default()) }?;
        let page = if o.page_width == 0.0 && o.page_height == 0.0 {
            PageSize::Image
        } else if o.page_width > 0.0 && o.page_height > 0.0 {
            PageSize::Fit {
                width: o.page_width,
                height: o.page_height,
            }
        } else {
            return Err(bad(
                "page_width and page_height are both 0, or both positive",
            ));
        };
        // SAFETY: per this function's contract.
        let open = unsafe {
            read_options(open_opts, QuireOpenOptions::default())?
                .engine()?
                .0
        };
        let doc = quire_pdf::images_to_pdf(
            &slices,
            &ImagesOptions {
                page,
                margin: o.margin,
                dpi: o.dpi,
            },
            open,
        )?;
        *out = QuireDoc::new(doc, Vec::new());
        Ok(())
    })
}
