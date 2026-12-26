//! Barcodes (`quire_pdf::barcode`): making them, and finding them in pages
//! and gray images. Kinds are named as `BarcodeKind::as_str` names them
//! (`qrcode`, `code128`, `ean13`, ...).

use std::ffi::c_char;
use std::fmt::Write as _;
use std::ptr;

use quire_pdf::{
    Barcode, BarcodeCorrection, BarcodeKind, BarcodeOptions, BarcodeReadOptions, FoundBarcode,
    Rect, read_barcodes,
};

use crate::forms::str_list;
use crate::write::drawing_mut;
use crate::{
    QuireBuffer, QuireDoc, QuireDrawing, QuireStatus, Result, bad, bytes, doc_ref, guard, json_num,
    json_str, opt_str, out_ptr, page_index, read_options,
};

/// The engine's limit on `read_barcodes`, checked here so that a larger
/// size never becomes a slice.
const MAX_PIXELS: u64 = 64_000_000;

/// Options for `quire_drawing_barcode` and `quire_barcode_json`. Fill with
/// `quire_barcode_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireBarcodeOptions {
    /// `sizeof(QuireBarcodeOptions)`, set by `quire_barcode_options_init`.
    pub struct_size: usize,
    /// Error correction, for qrcode, aztec and pdf417 only: 0 low, 1 medium,
    /// 2 quartile, 3 high, or -1 for the default (medium). Default -1.
    pub correction: i32,
    /// Blank margin in modules, 0–100 (linear kinds: left and right only),
    /// or -1 for what the symbology recommends. Default -1.
    pub quiet_zone: i32,
}

impl Default for QuireBarcodeOptions {
    fn default() -> Self {
        QuireBarcodeOptions {
            struct_size: size_of::<QuireBarcodeOptions>(),
            correction: -1,
            quiet_zone: -1,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_barcode_options_init(opts: *mut QuireBarcodeOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireBarcodeOptions::default();
    }
}

impl QuireBarcodeOptions {
    fn engine(&self) -> Result<BarcodeOptions> {
        let correction = match self.correction {
            -1 => None,
            0 => Some(BarcodeCorrection::Low),
            1 => Some(BarcodeCorrection::Medium),
            2 => Some(BarcodeCorrection::Quartile),
            3 => Some(BarcodeCorrection::High),
            _ => return Err(bad("correction is -1 to 3")),
        };
        let quiet_zone = match self.quiet_zone {
            -1 => None,
            q => Some(
                u32::try_from(q)
                    .ok()
                    .filter(|&q| q <= 100)
                    .ok_or_else(|| bad("quiet_zone is -1 to 100"))?,
            ),
        };
        Ok(BarcodeOptions {
            correction,
            quiet_zone,
        })
    }
}

/// Options for `quire_page_barcodes_json` and `quire_read_barcodes_json`.
/// Fill with `quire_barcode_read_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireBarcodeReadOptions {
    /// `sizeof(QuireBarcodeReadOptions)`, set by
    /// `quire_barcode_read_options_init`.
    pub struct_size: usize,
    /// Resolution `quire_page_barcodes_json` renders at, 36–600.
    /// `quire_read_barcodes_json` doesn't use it, but it must be in range.
    /// Default 200.
    pub dpi: f64,
    /// `kind_count` kind names to look for; NULL and 0 (the default) for
    /// every kind. An EAN-13 number starting with 0 is reported as upca when
    /// both are looked for.
    pub kinds: *const *const c_char,
    pub kind_count: usize,
    /// Most barcodes returned. Default 256.
    pub max: usize,
}

impl Default for QuireBarcodeReadOptions {
    fn default() -> Self {
        let o = BarcodeReadOptions::default();
        QuireBarcodeReadOptions {
            struct_size: size_of::<QuireBarcodeReadOptions>(),
            dpi: o.dpi,
            kinds: ptr::null(),
            kind_count: 0,
            max: o.max,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_barcode_read_options_init(opts: *mut QuireBarcodeReadOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireBarcodeReadOptions::default();
    }
}

impl QuireBarcodeReadOptions {
    /// # Safety
    /// `kinds` is NULL or valid for `kind_count` NUL-terminated strings.
    unsafe fn engine(&self) -> Result<BarcodeReadOptions> {
        // SAFETY: per this function's contract.
        let names = unsafe { str_list(self.kinds, self.kind_count, "kinds") }?;
        let kinds = names
            .unwrap_or_default()
            .iter()
            .map(|n| kind_named(n))
            .collect::<Result<_>>()?;
        Ok(BarcodeReadOptions {
            kinds,
            dpi: self.dpi,
            max: self.max,
            ..BarcodeReadOptions::default()
        })
    }
}

fn kind_named(name: &str) -> Result<BarcodeKind> {
    BarcodeKind::from_name(name).ok_or_else(|| bad(&format!("unknown barcode kind '{name}'")))
}

/// The barcode the caller described.
///
/// # Safety
/// `kind` and `text` are NULL or NUL-terminated strings; `opts` is NULL or
/// filled by `quire_barcode_options_init`.
unsafe fn make(
    kind: *const c_char,
    text: *const c_char,
    opts: *const QuireBarcodeOptions,
) -> Result<Barcode> {
    // SAFETY: per this function's contract.
    let kind = unsafe { opt_str(kind, "kind") }?.ok_or_else(|| bad("kind is NULL"))?;
    // SAFETY: per this function's contract.
    let text = unsafe { opt_str(text, "text") }?.ok_or_else(|| bad("text is NULL"))?;
    // SAFETY: per this function's contract.
    let opts = unsafe { read_options(opts, QuireBarcodeOptions::default()) }?.engine()?;
    Barcode::new(kind_named(&kind)?, &text, &opts)
}

/// Add a barcode of `kind` holding `text` (UTF-8) to `drawing`, as black
/// bars in `rect` (`[x0, y0, x1, y1]`). 2D kinds keep square modules and are
/// centred in it; linear kinds fill it. No background is painted, so put it
/// on a light part of the page. `opts` may be NULL for the defaults. A
/// failed call adds nothing.
///
/// Text the kind can't hold is `QUIRE_STATUS_INVALID_ARGUMENT`; a kind that
/// can only be read (databar, databarexpanded, maxicode, microqrcode,
/// rmqrcode) is `QUIRE_STATUS_UNSUPPORTED`.
///
/// # Safety
/// `drawing` is a live `QuireDrawing` handle; `kind` and `text` are
/// NUL-terminated strings; `rect` is valid for 4 doubles; `opts` is NULL or
/// filled by `quire_barcode_options_init`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_barcode(
    drawing: *mut QuireDrawing,
    kind: *const c_char,
    text: *const c_char,
    rect: *const [f64; 4],
    opts: *const QuireBarcodeOptions,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let &[x0, y0, x1, y1] = unsafe { rect.as_ref() }.ok_or_else(|| bad("rect is NULL"))?;
        // SAFETY: per this function's contract.
        let barcode = unsafe { make(kind, text, opts) }?;
        // SAFETY: per this function's contract.
        barcode.draw(unsafe { drawing_mut(drawing) }?, Rect::new(x0, y0, x1, y1))
    })
}

/// The modules of a barcode of `kind` holding `text`, to draw it yourself, as
/// UTF-8 JSON: `{"kind", "text", "width", "height", "modules"}`. `modules` is
/// `width` × `height` characters, row by row, `1` for dark and `0` for light,
/// quiet zone included; `height` is 1 for linear kinds. `text` is as encoded,
/// with any check digit or start and stop letters added. `opts` and the
/// errors are as for `quire_drawing_barcode`.
///
/// # Safety
/// `kind` and `text` are NUL-terminated strings; `opts` is NULL or filled by
/// `quire_barcode_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_barcode_json(
    kind: *const c_char,
    text: *const c_char,
    opts: *const QuireBarcodeOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let barcode = unsafe { make(kind, text, opts) }?;
        let mut s = String::from("{\"kind\":");
        json_str(&mut s, barcode.kind().as_str());
        s.push_str(",\"text\":");
        json_str(&mut s, barcode.text());
        let _ = write!(
            s,
            ",\"width\":{},\"height\":{},\"modules\":\"",
            barcode.width(),
            barcode.height()
        );
        s.extend(
            barcode
                .modules()
                .iter()
                .map(|&m| if m == 0 { '0' } else { '1' }),
        );
        s.push_str("\"}");
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

fn found_json(found: &[FoundBarcode]) -> Vec<u8> {
    let mut s = String::from("[");
    for (i, b) in found.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"kind\":");
        json_str(&mut s, b.kind.as_str());
        s.push_str(",\"text\":");
        json_str(&mut s, &b.text);
        s.push_str(",\"rect\":[");
        for (k, v) in [b.rect.x0, b.rect.y0, b.rect.x1, b.rect.y1]
            .into_iter()
            .enumerate()
        {
            if k > 0 {
                s.push(',');
            }
            json_num(&mut s, v);
        }
        s.push_str("]}");
    }
    s.push(']');
    s.into_bytes()
}

/// The barcodes on page `page`, annotations included, found by rendering it
/// in gray at `opts->dpi` (less for a very large page). The page is rendered
/// with the layers `quire_set_render_layers` chose and only the fonts it embeds
/// or Quire bundles.
/// `opts` may be NULL for the defaults. The result is a UTF-8 JSON array of
/// `{"kind", "text", "rect": [x0, y0, x1, y1]}`, top to bottom then left to
/// right, `rect` approximate, in points of the page as shown, origin top
/// left.
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or filled by
/// `quire_barcode_read_options_init` with valid pointers; `out` is valid for
/// writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_barcodes_json(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireBarcodeReadOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireBarcodeReadOptions::default()) }?;
        // SAFETY: per this function's contract.
        let mut o = unsafe { o.engine() }?;
        o.layers = d.layers.clone();
        let found = d.doc.page_barcodes(page_index(page)?, &o)?;
        *out = QuireBuffer::from_vec(found_json(&found));
        Ok(())
    })
}

/// The barcodes in a gray image: `gray` is `width` × `height` bytes, row by
/// row, 0 for black, at most 64 million pixels. The result is as for
/// `quire_page_barcodes_json`, with `rect` in pixels.
///
/// # Safety
/// `gray` is valid for `width` × `height` bytes; `opts` is NULL or filled by
/// `quire_barcode_read_options_init` with valid pointers; `out` is valid for
/// writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_read_barcodes_json(
    gray: *const u8,
    width: u32,
    height: u32,
    opts: *const QuireBarcodeReadOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireBarcodeReadOptions::default()) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { o.engine() }?;
        let pixels = u64::from(width).saturating_mul(u64::from(height));
        let len = usize::try_from(pixels)
            .ok()
            .filter(|_| pixels <= MAX_PIXELS)
            .ok_or_else(|| bad("image is too large (at most 64 million pixels)"))?;
        // SAFETY: per this function's contract.
        let gray = unsafe { bytes(gray, len) }?;
        let found = read_barcodes(gray, width, height, &o)?;
        *out = QuireBuffer::from_vec(found_json(&found));
        Ok(())
    })
}
