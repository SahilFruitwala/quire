//! C ABI for the Quire PDF engine (#145, D148, D151, D152).
//!
//! Conventions, for every function (the header `include/quire.h` repeats
//! them):
//!
//! - **Handles:** `QuireDoc` is opaque. `quire_open`, `quire_create` and
//!   `quire_merge` make one; `quire_free` releases it. A handle may move
//!   between threads but must not be used by two threads at once.
//! - **Status:** functions that can fail return a `QuireStatus`; `QUIRE_OK`
//!   is 0. On failure, `quire_last_error_message` and `quire_last_error_code`
//!   describe the error, per thread, until the next failure on that thread.
//!   Outputs are cleared (null, 0, empty) before any work, so a failed call
//!   never leaves a stale value behind.
//! - **Buffers:** bytes the engine returns live in a `QuireBuffer`, released
//!   with `quire_buffer_free`. Inputs are borrowed for the call only.
//! - **Pages** are numbered from 1, as in the JS API.
//! - **Option structs** start with `struct_size`; fill them with their
//!   `_init` function. A struct from an older header (smaller size) keeps the
//!   defaults for the fields it lacks, so fields can be added without
//!   breaking callers built against an earlier version.
//! - **No panics escape:** each call runs under `catch_unwind`; an engine
//!   panic becomes `QUIRE_STATUS_INTERNAL`.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::{LazyLock, Mutex, PoisonError};

use quire_pdf::{
    Document, Error, ErrorKind, FontSet, FontSlot, ImageOptions, LimitKind, ObjId, OpenOptions,
    PixelFormat, RenderCache, RenderOptions, SaveOptions, TextOptions, Warning,
};

mod annots;
mod attach;
mod barcode;
mod docx;
mod extract;
mod forms;
mod history;
mod layers;
mod nav;
mod objects;
mod open;
mod pages;
mod sign;
mod tables;
mod text;
mod write;

pub use annots::*;
pub use attach::*;
pub use barcode::*;
pub use docx::*;
pub use extract::*;
pub use forms::*;
pub use history::*;
pub use layers::*;
pub use nav::*;
pub use objects::*;
pub use open::*;
pub use pages::*;
pub use sign::*;
pub use tables::*;
pub use text::*;
pub use write::*;

type Result<T> = std::result::Result<T, Error>;

// ---- Status and errors ----

/// The result of a call. `QUIRE_STATUS_OK` (0) is success; the others name
/// the engine's error kinds (`ErrorKind`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuireStatus {
    Ok = 0,
    /// Unrecoverable syntax problem, or a warning escalated by strict mode.
    Syntax = 1,
    /// Cross-reference data could not be read or rebuilt.
    Xref = 2,
    /// A feature the engine does not implement.
    Unsupported = 3,
    /// Encrypted with a handler or method Quire does not support.
    Encrypted = 4,
    /// Encrypted, and the password (or the empty password) is wrong.
    Password = 5,
    /// A resource limit (D14) was exceeded; the error code names which.
    Limit = 6,
    /// The caller passed an invalid argument (including a null pointer).
    InvalidArgument = 7,
    /// An engine bug, or a panic caught at the boundary.
    Internal = 8,
}

struct LastError {
    code: CString,
    message: CString,
}

thread_local! {
    static LAST_ERROR: RefCell<Option<LastError>> = const { RefCell::new(None) };
}

/// A C string from `s`, with any NUL bytes replaced.
fn c_string(s: &str) -> CString {
    CString::new(s.replace('\0', "\u{FFFD}")).unwrap_or_default()
}

fn set_error(e: &Error) {
    let last = LastError {
        code: c_string(&error_code(e)),
        message: c_string(e.message()),
    };
    // `try_with`: during thread teardown there is nowhere to record it.
    let _ = LAST_ERROR.try_with(|l| *l.borrow_mut() = Some(last));
}

fn status_of(e: &Error) -> QuireStatus {
    match e.kind {
        ErrorKind::Syntax => QuireStatus::Syntax,
        ErrorKind::Xref => QuireStatus::Xref,
        ErrorKind::Unsupported => QuireStatus::Unsupported,
        ErrorKind::Encrypted => QuireStatus::Encrypted,
        ErrorKind::Password => QuireStatus::Password,
        ErrorKind::Limit(_) => QuireStatus::Limit,
        ErrorKind::InvalidArgument => QuireStatus::InvalidArgument,
        ErrorKind::Internal => QuireStatus::Internal,
    }
}

/// The same codes as the JS API's `QuireError.code` (D17).
fn error_code(e: &Error) -> String {
    if let Some(c) = e.code {
        return c.as_str().to_string();
    }
    match e.kind {
        ErrorKind::Syntax => "syntax".into(),
        ErrorKind::Xref => "xref".into(),
        ErrorKind::Unsupported => "unsupported".into(),
        ErrorKind::Encrypted => "encrypted".into(),
        ErrorKind::Password => "password".into(),
        ErrorKind::InvalidArgument => "invalid-argument".into(),
        ErrorKind::Internal => "internal".into(),
        ErrorKind::Limit(k) => format!(
            "limit:{}",
            match k {
                LimitKind::FileSize => "file-size",
                LimitKind::ObjectCount => "objects",
                LimitKind::StreamDecoded => "decoded-per-stream",
                LimitKind::TotalDecoded => "decoded-per-document",
                LimitKind::NestingDepth => "nesting-depth",
                LimitKind::ResolveDepth => "ref-chain-depth",
                LimitKind::XrefSections => "xref-sections",
                LimitKind::Work => "work",
            }
        ),
    }
}

fn bad(msg: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, msg.to_owned())
}

/// Run `f` at the boundary: its error, or a panic, becomes a status and
/// the thread's last error.
fn guard(f: impl FnOnce() -> Result<()>) -> QuireStatus {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => QuireStatus::Ok,
        Ok(Err(e)) => {
            set_error(&e);
            status_of(&e)
        }
        Err(_) => {
            set_error(&Error::new(ErrorKind::Internal, "panic in the engine"));
            QuireStatus::Internal
        }
    }
}

/// The message of the last failed call on this thread, or NULL if none
/// has failed. Valid until the next failure on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn quire_last_error_message() -> *const c_char {
    LAST_ERROR
        .try_with(|l| {
            l.borrow()
                .as_ref()
                .map_or(ptr::null(), |e| e.message.as_ptr())
        })
        .unwrap_or(ptr::null())
}

/// The code of the last failed call on this thread (`syntax`, `password`,
/// `limit:objects`, a warning code in strict mode, ...: the JS API's
/// `QuireError.code`), or NULL if none has failed. Valid until the next
/// failure on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn quire_last_error_code() -> *const c_char {
    LAST_ERROR
        .try_with(|l| l.borrow().as_ref().map_or(ptr::null(), |e| e.code.as_ptr()))
        .unwrap_or(ptr::null())
}

/// The engine version, such as `1.28.0`. A static string.
#[unsafe(no_mangle)]
pub extern "C" fn quire_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

// ---- Buffers ----

/// Bytes owned by the engine. Release with `quire_buffer_free`.
#[repr(C)]
#[derive(Debug)]
pub struct QuireBuffer {
    pub data: *mut u8,
    pub len: usize,
}

impl QuireBuffer {
    const EMPTY: QuireBuffer = QuireBuffer {
        data: ptr::null_mut(),
        len: 0,
    };

    /// An empty result is `{NULL, 0}`, not a dangling pointer, which C may
    /// not pass even to `memcpy` with length 0.
    fn from_vec(v: Vec<u8>) -> QuireBuffer {
        if v.is_empty() {
            return QuireBuffer::EMPTY;
        }
        let b = v.into_boxed_slice();
        let len = b.len();
        QuireBuffer {
            data: Box::into_raw(b).cast(),
            len,
        }
    }
}

/// Release `buf`'s bytes and set it to `{NULL, 0}`. NULL, or a buffer
/// already freed or never filled, is a no-op.
///
/// # Safety
/// `buf` is NULL or points to a `QuireBuffer` that the engine filled, or
/// that is `{NULL, 0}`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_buffer_free(buf: *mut QuireBuffer) {
    // SAFETY: the caller passes NULL or a valid, writable QuireBuffer.
    let Some(buf) = (unsafe { buf.as_mut() }) else {
        return;
    };
    if !buf.data.is_null() {
        let slice = ptr::slice_from_raw_parts_mut(buf.data, buf.len);
        // SAFETY: `data` and `len` came from `Box<[u8]>::into_raw` in
        // `from_vec`, and are reset below so they are freed only once.
        drop(unsafe { Box::from_raw(slice) });
    }
    *buf = QuireBuffer::EMPTY;
}

// ---- Pointer checks ----

/// `len` bytes at `data`; NULL is allowed only when `len` is 0.
///
/// # Safety
/// `data` is NULL or valid for `len` bytes for `'a`.
unsafe fn bytes<'a>(data: *const u8, len: usize) -> Result<&'a [u8]> {
    if len == 0 {
        return Ok(&[]);
    }
    if data.is_null() {
        return Err(bad("data is NULL"));
    }
    // SAFETY: non-null, and the caller vouches for `len` bytes.
    Ok(unsafe { std::slice::from_raw_parts(data, len) })
}

/// A NUL-terminated UTF-8 string, or `None` for NULL.
///
/// # Safety
/// `s` is NULL or a valid NUL-terminated string.
unsafe fn opt_str(s: *const c_char, what: &str) -> Result<Option<String>> {
    if s.is_null() {
        return Ok(None);
    }
    // SAFETY: non-null and NUL-terminated per the caller.
    let c = unsafe { CStr::from_ptr(s) };
    c.to_str()
        .map(|s| Some(s.to_owned()))
        .map_err(|_| bad(&format!("{what} is not UTF-8")))
}

/// Writable output `out`.
///
/// # Safety
/// `out` is NULL or valid for writes of `T`.
unsafe fn out_ptr<'a, T>(out: *mut T, what: &str) -> Result<&'a mut T> {
    // SAFETY: the caller vouches for NULL or a valid, writable T. Callers
    // write a whole value before reading it.
    unsafe { out.as_mut() }.ok_or_else(|| bad(&format!("{what} is NULL")))
}

/// # Safety
/// `doc` is NULL or a live handle.
unsafe fn doc_ref<'a>(doc: *const QuireDoc) -> Result<&'a QuireDoc> {
    // SAFETY: the caller passes NULL or a live handle from this library.
    unsafe { doc.as_ref() }.ok_or_else(|| bad("doc is NULL"))
}

/// For a call that may edit: it is an undo step of its own (D297).
///
/// # Safety
/// `doc` is NULL or a live handle not used elsewhere during the call.
unsafe fn doc_mut<'a>(doc: *mut QuireDoc) -> Result<&'a mut QuireDoc> {
    // SAFETY: as `doc_ref`, and the handle is not shared during the call.
    let d = unsafe { doc.as_mut() }.ok_or_else(|| bad("doc is NULL"))?;
    d.doc.checkpoint();
    Ok(d)
}

/// 1-based page numbers to 0-based indices.
///
/// # Safety
/// `pages` is NULL or valid for `count` values.
unsafe fn page_list(pages: *const u32, count: usize) -> Result<Vec<usize>> {
    if count == 0 {
        return Err(bad("no pages selected"));
    }
    if pages.is_null() {
        return Err(bad("pages is NULL"));
    }
    // SAFETY: non-null and valid for `count` values per the caller.
    let pages = unsafe { std::slice::from_raw_parts(pages, count) };
    pages.iter().map(|&p| page_index(p)).collect()
}

fn page_index(page: u32) -> Result<usize> {
    (page as usize)
        .checked_sub(1)
        .ok_or_else(|| bad("page numbers are 1-based"))
}

/// An option struct from the caller: the defaults, overwritten by the
/// first `struct_size` bytes it gave (D148). `T` starts with
/// `struct_size: usize`.
///
/// For this to hold across versions, option structs only grow at the end,
/// and a new field starts at or past the old `sizeof` (add a reserved
/// field to get there if needed): an older caller's trailing padding must
/// never be copied into a new field, where it could be an invalid `bool`.
///
/// # Safety
/// `p` is NULL or points to `struct_size` readable bytes of a `T` whose
/// fields hold valid values.
unsafe fn read_options<T: Copy>(p: *const T, defaults: T) -> Result<T> {
    let mut out = defaults;
    if p.is_null() {
        return Ok(out);
    }
    // SAFETY: a non-null option struct starts with its size.
    let size = unsafe { p.cast::<usize>().read_unaligned() };
    if size < size_of::<usize>() {
        return Err(bad("struct_size is too small; call the _init function"));
    }
    let n = size.min(size_of::<T>());
    // SAFETY: the caller's struct has `size >= n` readable bytes; `out` is
    // a `T`, at least `n` bytes; each field copied in holds a valid value.
    unsafe {
        ptr::copy_nonoverlapping(p.cast::<u8>(), ptr::from_mut(&mut out).cast::<u8>(), n);
    }
    Ok(out)
}

// ---- Fonts ----

/// Substitute fonts for text whose font isn't embedded (#116), shared by
/// every render in the process.
/// Always one set, cloned for each render: a render cache is keyed on the
/// set's identity (D74), so a fresh empty set per render would empty every
/// handle's cache.
static FONTS: LazyLock<Mutex<FontSet>> = LazyLock::new(|| Mutex::new(FontSet::default()));

fn fonts() -> FontSet {
    FONTS.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Register a substitute font (`.ttf`, `.otf`, `.pfb` or `.pfa` bytes) for
/// slot `slot` (`sans`, `serif-bold`, `symbol`, `cjk-japanese`, ...), used
/// by every later render in the process ahead of the bundled standard-14
/// fallback fonts. The bytes are copied.
///
/// # Safety
/// `slot` is a NUL-terminated string; `data` is valid for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_register_font(
    slot: *const c_char,
    data: *const u8,
    len: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let name = unsafe { opt_str(slot, "slot") }?.ok_or_else(|| bad("slot is NULL"))?;
        // SAFETY: per this function's contract.
        let data = unsafe { bytes(data, len) }?;
        let slot = FontSlot::from_name(&name)
            .ok_or_else(|| bad(&format!("unknown font slot '{name}'")))?;
        FONTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .add(slot, data)
    })
}

/// Remove every registered substitute font.
#[unsafe(no_mangle)]
pub extern "C" fn quire_clear_fonts() {
    *FONTS.lock().unwrap_or_else(PoisonError::into_inner) = FontSet::new();
}

// ---- Documents ----

/// An open document. Opaque to C.
pub struct QuireDoc {
    doc: Document,
    /// Warnings of the inputs it was merged from (D17).
    inherited: Vec<Warning>,
    /// Fonts and glyphs kept between renders (D74).
    render: RenderCell,
    /// Reusable pixel buffer backing `quire_render_page_view` (D159).
    pixels: RefCell<Vec<u8>>,
    /// The layers every render shows or hides (`quire_set_render_layers`).
    layers: Vec<(ObjId, bool)>,
}

/// A document's render cache, which may move to another thread with its
/// handle (D148).
#[derive(Default)]
struct RenderCell(RefCell<RenderCache>);

// SAFETY: `RenderCache` is not `Send` only because it holds `Rc`s
// (fonts, paths, glyph bitmaps). Each is created by a render into this
// cache, and no clone outlives that render anywhere but in the cache:
// the document, the substitute fonts and the returned pixmap are all
// `Send` (asserted below), so none of them can hold one. Moving the cache
// therefore moves every clone of each `Rc` together, and the handle is
// never used by two threads at once (the header's contract), so no
// reference count is touched from two threads.
unsafe impl Send for RenderCell {}

const _: () = {
    const fn send<T: Send>() {}
    const fn sync<T: Sync>() {}
    send::<Document>();
    send::<FontSet>();
    sync::<FontSet>();
    send::<quire_pdf::Pixmap>();
};

impl QuireDoc {
    fn new(doc: Document, inherited: Vec<Warning>) -> *mut QuireDoc {
        Box::into_raw(Box::new(QuireDoc {
            doc,
            inherited,
            render: RenderCell::default(),
            pixels: RefCell::new(Vec::new()),
            layers: Vec::new(),
        }))
    }
}

/// Open `len` bytes at `data`: a PDF, a comic book archive (CBZ, CBT) or an
/// image (D145), detected from the bytes. `password` (UTF-8, may be NULL)
/// is the user or owner password of an encrypted PDF. The bytes are
/// copied. On success `*out` is a new handle; release it with `quire_free`.
///
/// # Safety
/// `data` is valid for `len` bytes; `password` is NULL or a NUL-terminated
/// string; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_open(
    data: *const u8,
    len: usize,
    password: *const c_char,
    out: *mut *mut QuireDoc,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = ptr::null_mut();
        // SAFETY: per this function's contract.
        let data = unsafe { bytes(data, len) }?;
        // SAFETY: per this function's contract.
        let password = unsafe { opt_str(password, "password") }?;
        let opts = OpenOptions {
            password,
            ..OpenOptions::default()
        };
        let doc = quire_pdf::formats::open(data.to_vec(), opts)?;
        *out = QuireDoc::new(doc, Vec::new());
        Ok(())
    })
}

/// A new document with no pages.
///
/// # Safety
/// `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_create(out: *mut *mut QuireDoc) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireDoc::new(Document::empty(OpenOptions::default()), Vec::new());
        Ok(())
    })
}

/// Release a handle. NULL is a no-op.
///
/// # Safety
/// `doc` is NULL or a live handle, not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_free(doc: *mut QuireDoc) {
    if !doc.is_null() {
        // SAFETY: a live handle from `QuireDoc::new`, freed only once.
        drop(unsafe { Box::from_raw(doc) });
    }
}

/// The number of pages.
///
/// # Safety
/// `doc` is a live handle; `count` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_count(doc: *const QuireDoc, count: *mut u32) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let count = unsafe { out_ptr(count, "count") }?;
        *count = 0;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let n = d.doc.page_tree()?.pages.len();
        *count =
            u32::try_from(n).map_err(|_| Error::new(ErrorKind::Internal, "page count overflow"))?;
        Ok(())
    })
}

/// Page `page`'s displayed size in points: the crop box after rotation,
/// times the user unit.
///
/// # Safety
/// `doc` is a live handle; `width` and `height` are valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_size(
    doc: *const QuireDoc,
    page: u32,
    width: *mut f64,
    height: *mut f64,
) -> QuireStatus {
    guard(|| {
        // Clear each output given before failing on a NULL one.
        // SAFETY: per this function's contract.
        let mut width = unsafe { width.as_mut() };
        // SAFETY: per this function's contract.
        let mut height = unsafe { height.as_mut() };
        for out in [&mut width, &mut height].into_iter().flatten() {
            **out = 0.0;
        }
        let (Some(width), Some(height)) = (width, height) else {
            return Err(bad("width or height is NULL"));
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let info = d.doc.page_info(page_index(page)?)?;
        *width = info.width;
        *height = info.height;
        Ok(())
    })
}

/// The document's warnings (and those of the documents it was merged
/// from) as a UTF-8 JSON array: `[{"code": ..., "msg": ..., "objId":
/// [num, gen], "offset": n}]`, `objId` and `offset` when known.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_warnings_json(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let own = d.doc.warnings();
        let mut s = String::from("[");
        for (i, w) in d.inherited.iter().chain(own.iter()).enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"code\":");
            json_str(&mut s, w.code.as_str());
            s.push_str(",\"msg\":");
            json_str(&mut s, &w.msg);
            obj_offset(&mut s, w.obj, w.offset);
            s.push('}');
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

// ---- Pages ----

/// Rotate pages `pages[0..count]` (1-based) clockwise by `degrees`, a
/// multiple of 90 (D42).
///
/// # Safety
/// `doc` is a live handle; `pages` is valid for `count` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_rotate_pages(
    doc: *mut QuireDoc,
    pages: *const u32,
    count: usize,
    degrees: i32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let pages = unsafe { page_list(pages, count) }?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.rotate_pages(&pages, i64::from(degrees))
    })
}

/// Delete pages `pages[0..count]` (1-based) (D42).
///
/// # Safety
/// `doc` is a live handle; `pages` is valid for `count` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_delete_pages(
    doc: *mut QuireDoc,
    pages: *const u32,
    count: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let pages = unsafe { page_list(pages, count) }?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.delete_pages(&pages)
    })
}

/// Put the pages in the order `order[0..count]` (1-based), which names
/// every page exactly once (#102).
///
/// # Safety
/// `doc` is a live handle; `order` is valid for `count` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_reorder_pages(
    doc: *mut QuireDoc,
    order: *const u32,
    count: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let order = unsafe { page_list(order, count) }?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.reorder_pages(&order)
    })
}

/// Merge every page of `docs[0..count]`, in order, into a new document
/// (D16); with `bookmarks`, one outline item per input (D58). The inputs
/// are unchanged. On success `*out` is a new handle.
///
/// # Safety
/// `docs` is valid for `count` live handles; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_merge(
    docs: *const *const QuireDoc,
    count: usize,
    bookmarks: bool,
    out: *mut *mut QuireDoc,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = ptr::null_mut();
        if count == 0 {
            return Err(bad("no documents to merge"));
        }
        if docs.is_null() {
            return Err(bad("docs is NULL"));
        }
        // SAFETY: non-null and valid for `count` pointers per the contract.
        let handles = unsafe { std::slice::from_raw_parts(docs, count) };
        let mut inputs = Vec::with_capacity(count);
        for &h in handles {
            // SAFETY: each is a live handle per the contract.
            inputs.push(unsafe { doc_ref(h) }?);
        }
        *out = pages::merge(
            &inputs,
            &vec![None; count],
            vec![None; count],
            bookmarks,
            false,
        )?;
        Ok(())
    })
}

// ---- Saving ----

/// Options for `quire_save`. Fill with `quire_save_options_init`, then set
/// fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireSaveOptions {
    /// `sizeof(QuireSaveOptions)`, set by `quire_save_options_init`.
    pub struct_size: usize,
    /// 0 leaves streams as they are; 1–9 is lossless compression (D22) at
    /// that zlib level: Flate streams recompressed, unfiltered streams
    /// Flate-encoded, duplicate objects merged. Default 0.
    pub compress_level: u8,
    /// A classic xref table with no object streams, instead of an xref
    /// stream with object streams. Default false.
    pub classic_xref: bool,
    /// 0 leaves images as they are; 1–100 re-encodes photos lossily at
    /// that JPEG quality (D23, D134). Default 0.
    pub image_quality: u8,
    /// With `image_quality`: downsample images drawn above this many dpi;
    /// 0 keeps their resolution. Default 150.
    pub max_dpi: u32,
    /// With `image_quality`: convert images to gray (D134). Default false.
    pub grayscale_images: bool,
    /// Convert text and vector colours to gray (D146). Default false.
    pub grayscale_content: bool,
    /// Drop unused resources and sanitize page content (D142). Default
    /// false.
    pub clean: bool,
    /// With `compress_level`: subset embedded TrueType fonts to the glyphs
    /// drawn (D41). Default false.
    pub subset_fonts: bool,
    /// Append changes to the original bytes instead of rewriting (D15).
    /// Default false.
    pub incremental: bool,
    /// Trim vector precision in page content to 0.01 pt (D133). Not with
    /// `incremental`. Default false. (Added in slice 3, D156.)
    pub trim_vectors: bool,
    /// Encrypt the output (D118): NULL for none (the default), else options
    /// filled by `quire_encrypt_options_init`. Not with `incremental`.
    /// (Added in slice 3, D156.)
    pub encrypt: *const QuireEncryptOptions,
    /// With `image_quality`: store black-and-white scans as 1-bit CCITT G4
    /// at no more than this dpi; 0 = off (the default). (Added in slice 4.)
    pub bilevel_dpi: u32,
    /// With `image_quality`: pick each JPEG's quality from `min_quality` up
    /// to `image_quality` by SSIM, in thousandths (1–1000, e.g. 955 = 0.955);
    /// 0 = off (the default). (Added in slice 4.)
    pub min_ssim: u16,
    /// With `min_ssim`: lowest JPEG quality the search may pick, 1–100
    /// (capped at `image_quality`). Default 30. (Added in slice 4.)
    pub min_quality: u8,
    /// With `image_quality`: offer colour images a 256-colour palette when
    /// PSNR is at least this many tenths of a dB (e.g. 400 = 40.0 dB);
    /// 0 = off (the default). (Added in slice 4.)
    pub min_palette_psnr: u16,
    /// With `compress_level`: recompress streams that are already
    /// Flate-encoded. Default true; false keeps existing Flate streams as
    /// they are. (Added in slice 4.)
    pub recompress_flate: bool,
}

/// AES-256 (PDF 2.0, any Unicode password). The default.
pub const QUIRE_ENCRYPT_AES_256: u32 = 0;
/// AES-128 (PDF 1.6, for older readers; Latin-1 passwords only).
pub const QUIRE_ENCRYPT_AES_128: u32 = 1;

/// Options for `QuireSaveOptions::encrypt`, as the JS `EncryptOptions`.
/// Fill with `quire_encrypt_options_init`, then set fields. Keys, salts and
/// IVs come from the operating system's random source on each save, so
/// two saves never give the same bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireEncryptOptions {
    /// `sizeof(QuireEncryptOptions)`, set by `quire_encrypt_options_init`.
    pub struct_size: usize,
    /// A `QUIRE_ENCRYPT_*` value. Default AES-256.
    pub method: u32,
    /// Needed to open the document; NULL or "" opens it without a prompt,
    /// with the permissions applied. Default NULL.
    pub user_password: *const c_char,
    /// Gives full access; NULL uses the user password. Default NULL.
    pub owner_password: *const c_char,
    /// What a reader may do when the document is opened with the user
    /// password; all default to true. Readers enforce these, not the file.
    pub print: bool,
    /// Print at full quality; needs `print`.
    pub print_high_quality: bool,
    /// Changes other than the ones below.
    pub modify: bool,
    /// Copy or extract text and graphics.
    pub copy: bool,
    /// Add or change annotations, and fill forms.
    pub annotate: bool,
    /// Fill existing form fields, even with `annotate` off.
    pub fill_forms: bool,
    /// Extract text and graphics for accessibility tools.
    pub accessibility: bool,
    /// Insert, rotate or delete pages and build bookmarks.
    pub assemble: bool,
}

impl Default for QuireEncryptOptions {
    fn default() -> Self {
        QuireEncryptOptions {
            struct_size: size_of::<QuireEncryptOptions>(),
            method: QUIRE_ENCRYPT_AES_256,
            user_password: ptr::null(),
            owner_password: ptr::null(),
            print: true,
            print_high_quality: true,
            modify: true,
            copy: true,
            annotate: true,
            fill_forms: true,
            accessibility: true,
            assemble: true,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_encrypt_options_init(opts: *mut QuireEncryptOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireEncryptOptions::default();
    }
}

impl QuireEncryptOptions {
    /// # Safety
    /// The password pointers are NULL or NUL-terminated strings.
    unsafe fn engine(&self) -> Result<quire_pdf::Encryption> {
        let method = match self.method {
            QUIRE_ENCRYPT_AES_256 => quire_pdf::EncryptMethod::Aes256,
            QUIRE_ENCRYPT_AES_128 => quire_pdf::EncryptMethod::Aes128,
            _ => return Err(bad("method is a QUIRE_ENCRYPT_* value")),
        };
        // SAFETY: per this function's contract.
        let user = unsafe { opt_str(self.user_password, "user_password") }?.unwrap_or_default();
        // SAFETY: per this function's contract.
        let owner = unsafe { opt_str(self.owner_password, "owner_password") }?;
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed)
            .map_err(|e| Error::new(ErrorKind::Internal, format!("no random source: {e}")))?;
        let permissions = quire_pdf::Permissions {
            print: self.print,
            print_high_quality: self.print_high_quality,
            modify: self.modify,
            copy: self.copy,
            annotate: self.annotate,
            fill_forms: self.fill_forms,
            accessibility: self.accessibility,
            assemble: self.assemble,
        };
        Ok(quire_pdf::Encryption {
            method,
            user_password: user,
            owner_password: owner,
            permissions,
            seed,
        })
    }
}

impl Default for QuireSaveOptions {
    fn default() -> Self {
        let im = ImageOptions::default();
        QuireSaveOptions {
            struct_size: size_of::<QuireSaveOptions>(),
            compress_level: 0,
            classic_xref: false,
            image_quality: 0,
            max_dpi: im.max_dpi.unwrap_or(0),
            grayscale_images: false,
            grayscale_content: false,
            clean: false,
            subset_fonts: false,
            incremental: false,
            trim_vectors: false,
            encrypt: ptr::null(),
            bilevel_dpi: 0,
            min_ssim: 0,
            min_quality: im.min_quality,
            min_palette_psnr: 0,
            recompress_flate: SaveOptions::default().recompress_flate,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_save_options_init(opts: *mut QuireSaveOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireSaveOptions::default();
    }
}

impl QuireSaveOptions {
    /// # Safety
    /// `encrypt` is NULL or options from `quire_encrypt_options_init`.
    unsafe fn engine(&self) -> Result<SaveOptions> {
        if self.compress_level > 9 {
            return Err(bad("compress_level is 0-9"));
        }
        if self.image_quality > 100 {
            return Err(bad("image_quality is 0-100"));
        }
        if self.min_ssim > 1000 {
            return Err(bad("min_ssim is 0-1000"));
        }
        if self.min_ssim > 0 && !(1..=100).contains(&self.min_quality) {
            return Err(bad("min_quality is 1-100"));
        }
        if (self.grayscale_images
            || self.bilevel_dpi > 0
            || self.min_ssim > 0
            || self.min_palette_psnr > 0)
            && self.image_quality == 0
        {
            return Err(bad("image options need image_quality"));
        }
        if self.subset_fonts && self.compress_level == 0 {
            return Err(bad("subset_fonts needs compress_level"));
        }
        let images = (self.image_quality > 0).then(|| ImageOptions {
            quality: self.image_quality,
            max_dpi: (self.max_dpi > 0).then_some(self.max_dpi),
            grayscale: self.grayscale_images,
            bilevel: (self.bilevel_dpi > 0).then_some(self.bilevel_dpi),
            min_ssim: (self.min_ssim > 0).then_some(self.min_ssim),
            min_quality: self.min_quality,
            min_palette_psnr: (self.min_palette_psnr > 0).then_some(self.min_palette_psnr),
        });
        Ok(SaveOptions {
            xref_stream: !self.classic_xref,
            compress: self.compress_level > 0,
            compress_level: if self.compress_level > 0 {
                self.compress_level
            } else {
                SaveOptions::default().compress_level
            },
            recompress_flate: self.recompress_flate,
            images,
            clean: self.clean,
            grayscale_content: self.grayscale_content,
            subset_fonts: self.subset_fonts,
            incremental: self.incremental,
            trim_vectors: self.trim_vectors,
            encrypt: match self.encrypt.is_null() {
                true => None,
                // SAFETY: per this function's contract.
                false => Some(unsafe {
                    read_options(self.encrypt, QuireEncryptOptions::default())?.engine()
                }?),
            },
            ..SaveOptions::default()
        })
    }
}

/// Save the document as PDF bytes into `*out`. `opts` may be NULL for the
/// defaults (a full rewrite, nothing compressed).
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or a struct filled by
/// `quire_save_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_save(
    doc: *const QuireDoc,
    opts: *const QuireSaveOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let opts = unsafe { read_options(opts, QuireSaveOptions::default())?.engine() }?;
        *out = QuireBuffer::from_vec(d.doc.save(&opts)?);
        Ok(())
    })
}

/// What `quire_save_to_target` did.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct QuireTargetResult {
    /// Whether the output fits the target.
    pub fit: bool,
    /// The step the output came from: 0 is lossless compress, `n` is entry
    /// `n` (1-based) of `quire_target_ladder_json`.
    pub step: u32,
    /// How many saves were made (at most four).
    pub tries: u32,
}

/// Save with the gentlest compress settings whose output fits `target`
/// bytes (#109, D141), into `*out`: lossless compress, then the steps of
/// `quire_target_ladder_json` from gentle to strong, bisected; the gentlest
/// output that fits, or the smallest when none does. `grayscale` converts
/// images and content colours to gray in every try. `base` (NULL for the
/// defaults) gives the settings every try starts from: the xref form,
/// zlib level, font subsetting, vector trimming, clean and encryption;
/// its image options are set by each step, and `incremental` is refused.
/// `*result` (which may be NULL) says which try was kept.
///
/// # Safety
/// `doc` is a live handle; `base` is NULL or a struct filled by
/// `quire_save_options_init`; `out` is valid for writes; `result` is NULL
/// or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_save_to_target(
    doc: *const QuireDoc,
    target: u64,
    grayscale: bool,
    base: *const QuireSaveOptions,
    out: *mut QuireBuffer,
    result: *mut QuireTargetResult,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        if let Some(r) = unsafe { result.as_mut() } {
            *r = QuireTargetResult::default();
        }
        if target == 0 {
            return Err(bad("target is a size in bytes above 0"));
        }
        // SAFETY: per this function's contract.
        let b = unsafe { read_options(base, QuireSaveOptions::default()) }?;
        if b.image_quality > 0 {
            return Err(bad(
                "base image options are set by each step: leave image_quality 0",
            ));
        }
        // SAFETY: per this function's contract.
        let save = unsafe { b.engine() }?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let opts = quire_pdf::TargetOptions {
            target,
            grayscale,
            save,
        };
        let r = d.doc.save_to_target(&opts)?;
        // SAFETY: per this function's contract.
        if let Some(res) = unsafe { result.as_mut() } {
            *res = QuireTargetResult {
                fit: r.fit,
                step: u32::try_from(r.step).unwrap_or(u32::MAX),
                tries: u32::try_from(r.tries).unwrap_or(u32::MAX),
            };
        }
        *out = QuireBuffer::from_vec(r.bytes);
        Ok(())
    })
}

/// The lossy steps `quire_save_to_target` tries (D141) as a UTF-8 JSON
/// array, as the JS `targetLadder()` gives them: `{"images": {"quality",
/// "maxDpi", "minQuality", "minSsim", "minPalettePsnr", "bilevel"},
/// "trimVectors"}`, SSIM 0–1, PSNR in dB, `bilevel` a dpi or false.
///
/// # Safety
/// `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_target_ladder_json(out: *mut QuireBuffer) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        let opt = |v: Option<String>| v.unwrap_or_else(|| "null".to_owned());
        let mut s = String::from("[");
        for (i, st) in quire_pdf::TARGET_LADDER.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let im = &st.images;
            let _ = write!(
                s,
                "{{\"images\":{{\"quality\":{},\"maxDpi\":{},\"minQuality\":{},\"minSsim\":{},\"minPalettePsnr\":{},\"bilevel\":{}}},\"trimVectors\":{}}}",
                im.quality,
                opt(im.max_dpi.map(|v| v.to_string())),
                im.min_quality,
                opt(im.min_ssim.map(|v| (f64::from(v) / 1000.0).to_string())),
                opt(im
                    .min_palette_psnr
                    .map(|v| (f64::from(v) / 10.0).to_string())),
                im.bilevel.map_or("false".to_owned(), |v| v.to_string()),
                st.trim_vectors,
            );
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

// ---- Rendering ----

/// `QuireRenderOptions::format`: 4 bytes per pixel, red, green, blue,
/// alpha (straight, not premultiplied).
pub const QUIRE_PIXELS_RGBA: u32 = 0;
/// 3 bytes per pixel.
pub const QUIRE_PIXELS_RGB: u32 = 1;
/// 1 byte per pixel.
pub const QUIRE_PIXELS_GRAY: u32 = 2;
/// 2 bytes per pixel, gray and alpha.
pub const QUIRE_PIXELS_GRAY_ALPHA: u32 = 3;

/// Options for `quire_render_page` and `quire_render_page_png`. Fill with
/// `quire_render_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireRenderOptions {
    /// `sizeof(QuireRenderOptions)`, set by `quire_render_options_init`.
    pub struct_size: usize,
    /// Pixels per point (1 = 72 dpi), when `dpi`, `width` and `height` are
    /// unset. Default 1.
    pub scale: f64,
    /// Dots per inch; overrides `scale` when above 0. Default 0.
    pub dpi: f64,
    /// Fit the page into this many pixels wide and/or high, keeping its
    /// aspect ratio; overrides `scale` and `dpi`. 0 = unset. Default 0.
    pub width: u32,
    pub height: u32,
    /// A `QUIRE_PIXELS_*` value. Default `QUIRE_PIXELS_RGBA`.
    pub format: u32,
    /// Background colour, RGB 0–1. Default white.
    pub background: [f64; 3],
    /// Start from transparent instead of `background` (formats with
    /// alpha). Default false.
    pub transparent: bool,
    /// Draw annotations' appearances (D91). Default true.
    pub annotations: bool,
    /// Draw only this rectangle of the page, `[x, y, width, height]` in
    /// pixels of the whole page at the chosen size, from its top left;
    /// width 0 = the whole page. The pixels are exactly the whole page's
    /// there (plan 3.2). Default whole page.
    pub region: [u32; 4],
    /// Unused; 0. It puts `text` past the padding of the struct of an older
    /// header.
    pub reserved: u32,
    /// Paint the text. False draws the page without it, as a background to
    /// set other text over; text in a clipping mode still clips. Default
    /// true.
    pub text: bool,
}

impl Default for QuireRenderOptions {
    fn default() -> Self {
        QuireRenderOptions {
            struct_size: size_of::<QuireRenderOptions>(),
            scale: 1.0,
            dpi: 0.0,
            width: 0,
            height: 0,
            format: QUIRE_PIXELS_RGBA,
            background: [1.0; 3],
            transparent: false,
            annotations: true,
            region: [0; 4],
            reserved: 0,
            text: true,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_options_init(opts: *mut QuireRenderOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireRenderOptions::default();
    }
}

impl QuireRenderOptions {
    fn engine(&self) -> Result<RenderOptions> {
        // `scale`, when it applies, is checked by the engine.
        let mut o = RenderOptions::default();
        o.scale = self.scale;
        o.dpi = (self.dpi > 0.0).then_some(self.dpi);
        o.width = (self.width > 0).then_some(self.width);
        o.height = (self.height > 0).then_some(self.height);
        o.format = match self.format {
            QUIRE_PIXELS_RGBA => PixelFormat::Rgba,
            QUIRE_PIXELS_RGB => PixelFormat::Rgb,
            QUIRE_PIXELS_GRAY => PixelFormat::Gray,
            QUIRE_PIXELS_GRAY_ALPHA => PixelFormat::GrayAlpha,
            _ => return Err(bad("format is a QUIRE_PIXELS_* value")),
        };
        o.background = self.background;
        o.transparent = self.transparent;
        o.annotations = self.annotations;
        o.region = (self.region[2] > 0).then_some(self.region);
        o.text = self.text;
        o.fonts = fonts();
        Ok(o)
    }
}

/// A rendered page. Release its pixels with `quire_buffer_free(&p.pixels)`.
#[repr(C)]
#[derive(Debug)]
pub struct QuirePixmap {
    /// Rows top to bottom, `stride` bytes each.
    pub pixels: QuireBuffer,
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: usize,
    /// Bytes per pixel: 4, 3, 1 or 2 for the `QUIRE_PIXELS_*` formats.
    pub channels: u32,
}

impl QuireDoc {
    /// `opts` (NULL for the defaults) with this handle's layer choice.
    ///
    /// # Safety
    /// As `read_options`.
    unsafe fn render_options(&self, opts: *const QuireRenderOptions) -> Result<RenderOptions> {
        // SAFETY: per this function's contract.
        let mut o = unsafe { read_options(opts, QuireRenderOptions::default()) }?.engine()?;
        o.layers.clone_from(&self.layers);
        Ok(o)
    }

    /// Vector output options: annotations on or off, the raster resolution
    /// (0 for the default, 150 dpi) and this handle's layer choice.
    fn vector_options(
        &self,
        annotations: bool,
        raster_dpi: f64,
    ) -> quire_pdf::render::VectorOptions {
        let mut o = quire_pdf::render::VectorOptions::default();
        o.annotations = annotations;
        if raster_dpi != 0.0 {
            o.raster_dpi = raster_dpi;
        }
        o.fonts = fonts();
        o.layers.clone_from(&self.layers);
        o
    }
}

/// Render page `page` (#123) into `*out`. `opts` may be NULL for the
/// defaults (72 dpi, RGBA on white, with annotations).
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or a struct filled by
/// `quire_render_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_page(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireRenderOptions,
    out: *mut QuirePixmap,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuirePixmap {
            pixels: QuireBuffer::EMPTY,
            width: 0,
            height: 0,
            stride: 0,
            channels: 0,
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { d.render_options(opts) }?;
        let p = d
            .doc
            .render_page_with(page_index(page)?, &o, &mut d.render.0.borrow_mut())?;
        *out = QuirePixmap {
            width: p.width,
            height: p.height,
            stride: p.stride,
            channels: u32::try_from(p.format.channels()).unwrap_or(4),
            pixels: QuireBuffer::from_vec(p.data),
        };
        Ok(())
    })
}

/// A borrowed view of a rendered page in the document's pixel buffer (D159).
/// Valid until the next `quire_render_page_view` call on the same document
/// or `quire_free(doc)`. Do not free `data`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuirePixmapView {
    /// Rows top to bottom, `stride` bytes each; borrowed from `doc`.
    pub data: *const u8,
    /// Byte length of `data`.
    pub len: usize,
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: usize,
    /// Bytes per pixel: 4, 3, 1 or 2 for the `QUIRE_PIXELS_*` formats.
    pub channels: u32,
}

/// Render page `page` into the document's reusable pixel buffer without
/// allocating a new output buffer (D159). `*out` borrows those pixels until
/// the next `quire_render_page_view` call on `doc` or `quire_free(doc)`.
/// `opts` may be NULL for the defaults.
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or a struct filled by
/// `quire_render_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_page_view(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireRenderOptions,
    out: *mut QuirePixmapView,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuirePixmapView {
            data: ptr::null(),
            len: 0,
            width: 0,
            height: 0,
            stride: 0,
            channels: 0,
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { d.render_options(opts) }?;
        let mut px = d.pixels.borrow_mut();
        let meta =
            d.doc
                .render_page_into(page_index(page)?, &o, &mut d.render.0.borrow_mut(), &mut px)?;
        *out = QuirePixmapView {
            data: if px.is_empty() {
                ptr::null()
            } else {
                px.as_ptr()
            },
            len: px.len(),
            width: meta.width,
            height: meta.height,
            stride: meta.stride,
            channels: u32::try_from(meta.format.channels()).unwrap_or(4),
        };
        Ok(())
    })
}

/// Render page `page` as a PNG file into `*out`. Options as for
/// `quire_render_page`.
///
/// # Safety
/// As `quire_render_page`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_page_png(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireRenderOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { d.render_options(opts) }?;
        let p = d
            .doc
            .render_page_with(page_index(page)?, &o, &mut d.render.0.borrow_mut())?;
        *out = QuireBuffer::from_vec(p.to_png());
        Ok(())
    })
}

/// Render page `page` as a JPEG file into `*out`, at `quality` 1–100 (85
/// is a good default). Options as for `quire_render_page`, but not
/// `transparent`: the gray formats give a grayscale JPEG, the others RGB.
///
/// # Safety
/// As `quire_render_page`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_page_jpeg(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireRenderOptions,
    quality: u8,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        if !(1..=100).contains(&quality) {
            return Err(bad("quality is 1-100"));
        }
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { d.render_options(opts) }?;
        if o.transparent {
            return Err(bad("JPEG has no transparency; render a PNG"));
        }
        let p = d
            .doc
            .render_page_with(page_index(page)?, &o, &mut d.render.0.borrow_mut())?;
        *out = QuireBuffer::from_vec(p.to_jpeg(quality)?);
        Ok(())
    })
}

/// Render page `page` as a binary PNM file into `*out` (D294): a PGM
/// (`P5`) for the gray formats, else a PPM (`P6`), uncompressed. Options as
/// for `quire_render_page`, but not `transparent`: PNM has no transparency,
/// so the alpha formats are composited over white.
///
/// # Safety
/// As `quire_render_page`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_page_pnm(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireRenderOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { d.render_options(opts) }?;
        if o.transparent {
            return Err(bad("PNM has no transparency; render a PAM or a PNG"));
        }
        let p = d
            .doc
            .render_page_with(page_index(page)?, &o, &mut d.render.0.borrow_mut())?;
        *out = QuireBuffer::from_vec(p.to_pnm()?);
        Ok(())
    })
}

/// Render page `page` as a PAM file (`P7`) into `*out` (D294),
/// uncompressed, with the channels of the chosen format: alpha is kept.
/// Options as for `quire_render_page`.
///
/// # Safety
/// As `quire_render_page`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_page_pam(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireRenderOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { d.render_options(opts) }?;
        let p = d
            .doc
            .render_page_with(page_index(page)?, &o, &mut d.render.0.borrow_mut())?;
        *out = QuireBuffer::from_vec(p.to_pam()?);
        Ok(())
    })
}

/// Render pages `pages[0..count]` (1-based, in this order; a page may
/// repeat; NULL and 0 for every page) as a comic book archive (CBZ, D294)
/// into `*out`: a ZIP of one image a page. `quality` 0 writes PNG images,
/// 1–100 JPEG at that quality. Each image records the resolution that gives
/// its page its size in points back. The default scale is 72 dpi, so set
/// `dpi` for a readable archive. Options as for `quire_render_page`, but
/// not `region`, and not `transparent` with JPEG.
///
/// # Safety
/// `doc` is a live handle; `pages` is NULL or valid for `count` values;
/// `opts` is NULL or a struct filled by `quire_render_options_init`; `out`
/// is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_cbz(
    doc: *const QuireDoc,
    pages: *const u32,
    count: usize,
    opts: *const QuireRenderOptions,
    quality: u8,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let pages = if pages.is_null() && count == 0 {
            (0..d.doc.page_tree()?.pages.len()).collect()
        } else {
            // SAFETY: per this function's contract.
            unsafe { page_list(pages, count) }?
        };
        // SAFETY: per this function's contract.
        let o = unsafe { d.render_options(opts) }?;
        let quality = (quality != 0).then_some(quality);
        *out = QuireBuffer::from_vec(d.doc.render_cbz(&pages, &o, quality)?);
        Ok(())
    })
}

// ---- Vector output (D152) ----

/// Page `page` as an SVG document (#144, D152), UTF-8 into `*out`, not
/// NUL-terminated. Paths are vectors, text glyph shapes, images embedded
/// PNGs; shadings and soft masks are images at `raster_dpi` (0 for 150).
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_page_svg(
    doc: *const QuireDoc,
    page: u32,
    annotations: bool,
    raster_dpi: f64,
    out: *mut QuireBuffer,
) -> QuireStatus {
    // SAFETY: per this function's contract.
    unsafe { render_svg(doc, page, annotations, raster_dpi, false, out) }
}

/// `quire_render_page_svg`, with the page's text also there as invisible
/// `<text>` over the drawing, to select, copy, search and read aloud.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_render_page_svg_selectable(
    doc: *const QuireDoc,
    page: u32,
    annotations: bool,
    raster_dpi: f64,
    out: *mut QuireBuffer,
) -> QuireStatus {
    // SAFETY: per this function's contract.
    unsafe { render_svg(doc, page, annotations, raster_dpi, true, out) }
}

/// # Safety
/// As `quire_render_page_svg`.
unsafe fn render_svg(
    doc: *const QuireDoc,
    page: u32,
    annotations: bool,
    raster_dpi: f64,
    selectable_text: bool,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut o = d.vector_options(annotations, raster_dpi);
        o.selectable_text = selectable_text;
        let svg = d.doc.render_page_svg(page_index(page)?, &o)?;
        *out = QuireBuffer::from_vec(svg.into_bytes());
        Ok(())
    })
}

/// Pages `pages[0..count]` (1-based; NULL and 0 for every page) drawn into
/// a new document as plain drawing commands (#139, D152), each upright at
/// its displayed size. `annotations` and `raster_dpi` as for
/// `quire_render_page_svg`. On success `*out` is a new handle.
///
/// # Safety
/// `doc` is a live handle; `pages` is NULL or valid for `count` values;
/// `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_pages_to_pdf(
    doc: *const QuireDoc,
    pages: *const u32,
    count: usize,
    annotations: bool,
    raster_dpi: f64,
    out: *mut *mut QuireDoc,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = ptr::null_mut();
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let pages = if pages.is_null() && count == 0 {
            (0..d.doc.page_tree()?.pages.len()).collect()
        } else {
            // SAFETY: per this function's contract.
            unsafe { page_list(pages, count) }?
        };
        let made = d
            .doc
            .pages_to_pdf(&pages, &d.vector_options(annotations, raster_dpi))?;
        *out = QuireDoc::new(made, Vec::new());
        Ok(())
    })
}

// ---- Text ----

/// Page `page`'s text in reading order (#126), UTF-8, into `*out`. Not
/// NUL-terminated: use `out->len`.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_text(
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
        let t = d
            .doc
            .page_text(page_index(page)?, &TextOptions::default())?;
        *out = QuireBuffer::from_vec(t.text().into_bytes());
        Ok(())
    })
}

// ---- JSON helpers ----

fn obj_offset(s: &mut String, obj: Option<ObjId>, offset: Option<u64>) {
    if let Some(id) = obj {
        let _ = write!(s, ",\"objId\":[{},{}]", id.num, id.generation);
    }
    if let Some(o) = offset {
        let _ = write!(s, ",\"offset\":{o}");
    }
}

/// A JSON number; `null` for NaN and infinities, which JSON can't hold.
fn json_num(s: &mut String, v: f64) {
    if v.is_finite() {
        let _ = write!(s, "{v}");
    } else {
        s.push_str("null");
    }
}

fn json_str(s: &mut String, v: &str) {
    s.push('"');
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(s, "\\u{:04x}", c as u32);
            }
            c => s.push(c),
        }
    }
    s.push('"');
}

#[cfg(test)]
mod tests;
