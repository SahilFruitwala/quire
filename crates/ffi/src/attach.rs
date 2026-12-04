//! Attached files (#132, D151).

use std::ffi::c_char;
use std::fmt::Write as _;

use quire_pdf::{AttachOptions, AttachmentSource, ObjId};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, bytes, doc_mut, doc_ref, guard, json_str,
    opt_str, out_ptr, page_index,
};

/// The attached files (#132) as a UTF-8 JSON array of `{"kind": ...,
/// "name": ..., "fileName": ..., ...}`. `kind` is `"embedded"` (the
/// document's embedded files, fetched by `name`), `"annotation"` (a file
/// attachment annotation, with `page`, 1-based, and `id`) or
/// `"associated"` (listed only in the catalog's `/AF`, with `id`). Also
/// `description`, `mime`, `size`, `created` and `modified` (ISO 8601) and
/// `relationship` when the file has them, and `embedded` (false for a
/// reference to an outside file).
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_attachments_json(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut s = String::from("[");
        for (i, a) in d.doc.attachments()?.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"kind\":");
            match &a.source {
                AttachmentSource::Annotation { page, id } => {
                    let _ = write!(
                        s,
                        "\"annotation\",\"page\":{},\"id\":{}",
                        page.saturating_add(1),
                        id.num
                    );
                }
                AttachmentSource::Associated(id) => {
                    let _ = write!(s, "\"associated\",\"id\":{}", id.num);
                }
                _ => s.push_str("\"embedded\""),
            }
            for (k, v) in [
                ("name", Some(&a.name)),
                ("fileName", Some(&a.file_name)),
                ("description", a.description.as_ref()),
                ("mime", a.mime.as_ref()),
                ("created", a.created.as_ref()),
                ("modified", a.modified.as_ref()),
                ("relationship", a.relationship.as_ref()),
            ] {
                if let Some(v) = v {
                    let _ = write!(s, ",\"{k}\":");
                    json_str(&mut s, v);
                }
            }
            if let Some(n) = a.size {
                let _ = write!(s, ",\"size\":{n}");
            }
            let _ = write!(s, ",\"embedded\":{}}}", a.embedded);
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// An attachment's bytes into `*out`: the embedded file `name` (UTF-8),
/// or, with `name` NULL, the attachment `id` from `quire_attachments_json`
/// on page `page` (an annotation) or with `page` 0 (an associated file).
///
/// # Safety
/// `doc` is a live handle; `name` is NULL or a NUL-terminated string;
/// `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_attachment_data(
    doc: *const QuireDoc,
    name: *const c_char,
    page: u32,
    id: u32,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let name = unsafe { opt_str(name, "name") }?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let source = match name {
            Some(n) => {
                let key = d
                    .doc
                    .embedded_key(&n)
                    .ok_or_else(|| bad(&format!("no embedded file named '{n}'")))?;
                AttachmentSource::Embedded(key)
            }
            None if id == 0 => return Err(bad("give a name or an attachment id")),
            None => {
                let id = ObjId {
                    num: id,
                    generation: 0,
                };
                if page == 0 {
                    AttachmentSource::Associated(id)
                } else {
                    AttachmentSource::Annotation {
                        page: page_index(page)?,
                        id,
                    }
                }
            }
        };
        *out = QuireBuffer::from_vec(d.doc.attachment_data(&source)?);
        Ok(())
    })
}

/// Options for `quire_add_attachment`: UTF-8 strings, each NULL for none.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireAttachOptions {
    pub description: *const c_char,
    /// MIME type, such as `text/csv`.
    pub mime: *const c_char,
    /// Modification date, ISO 8601.
    pub modified: *const c_char,
    /// `Source`, `Data`, `Alternative`, `Supplement` or `Unspecified`;
    /// when set, the file is also listed in the catalog's `/AF`, as PDF/A-3
    /// asks.
    pub relationship: *const c_char,
}

/// # Safety
/// Each of `o`'s fields is NULL or a NUL-terminated string.
unsafe fn attach_options(o: &QuireAttachOptions) -> Result<AttachOptions> {
    // SAFETY: per this function's contract.
    let s = |p, what| unsafe { opt_str(p, what) };
    let mut out = AttachOptions::default();
    out.description = s(o.description, "description")?;
    out.mime = s(o.mime, "mime")?;
    out.modified = s(o.modified, "modified")?;
    out.relationship = s(o.relationship, "relationship")?;
    // The JS API's checks: both are written as PDF names.
    if let Some(m) = &out.mime {
        let ok = m.chars().all(|c| c.is_ascii_graphic())
            && m.split_once('/')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
        if !ok {
            return Err(bad("mime looks like \"type/subtype\""));
        }
    }
    if let Some(r) = &out.relationship
        && (r.is_empty() || !r.chars().all(|c| c.is_ascii_alphabetic()))
    {
        return Err(bad("relationship is a name such as \"Source\""));
    }
    Ok(out)
}

/// Embed `len` bytes at `data` as the file `name` (UTF-8, not empty),
/// replacing an embedded file of that name (#132). `opts` may be NULL.
///
/// # Safety
/// `doc` is a live handle; `name` is a NUL-terminated string; `data` is
/// valid for `len` bytes; `opts` is NULL or points to a
/// `QuireAttachOptions` whose fields are NULL or NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_add_attachment(
    doc: *mut QuireDoc,
    name: *const c_char,
    data: *const u8,
    len: usize,
    opts: *const QuireAttachOptions,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let name = unsafe { opt_str(name, "name") }?.ok_or_else(|| bad("name is NULL"))?;
        if name.is_empty() {
            return Err(bad("name is empty"));
        }
        // SAFETY: per this function's contract.
        let data = unsafe { bytes(data, len) }?;
        // SAFETY: per this function's contract.
        let o = match unsafe { opts.as_ref() } {
            // SAFETY: per this function's contract.
            Some(o) => unsafe { attach_options(o) }?,
            None => AttachOptions::default(),
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.add_attachment(&name, data, &o)
    })
}

/// Remove the embedded file `name` (and its `/AF` entry).
///
/// # Safety
/// `doc` is a live handle; `name` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_remove_attachment(
    doc: *mut QuireDoc,
    name: *const c_char,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let name = unsafe { opt_str(name, "name") }?.ok_or_else(|| bad("name is NULL"))?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.remove_attachment(&name)
    })
}
