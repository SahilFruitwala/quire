//! Low-level PDF object API (#142, D143): values encoded with
//! `quire_pdf::wire` (little-endian tagged binary format).

use std::ffi::c_char;

use quire_pdf::{Document, Name, ObjId, Object, Stream, StreamData, wire};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, bytes, doc_mut, doc_ref, guard, opt_str,
    out_ptr, page_index,
};

fn obj_id(num: u32, generation: u32) -> Result<ObjId> {
    if num == 0 {
        return Err(bad("object number must be positive"));
    }
    let gen_u16 = u16::try_from(generation).map_err(|_| bad("generation out of range"))?;
    Ok(ObjId::new(num, gen_u16))
}

fn existing(doc: &Document, num: u32, generation: u32) -> Result<ObjId> {
    let id = obj_id(num, generation)?;
    if !doc.object_ids().contains(&id) {
        return Err(bad(&format!(
            "object {} {} does not exist",
            id.num, id.generation
        )));
    }
    Ok(id)
}

/// Read indirect object `num generation` in `quire_pdf::wire` binary form
/// into `*out` (references are not followed).
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_object_wire(
    doc: *const QuireDoc,
    num: u32,
    generation: u32,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let id = obj_id(num, generation)?;
        let mut buf = Vec::new();
        wire::encode(d.doc.get(id)?, &mut buf);
        *out = QuireBuffer::from_vec(buf);
        Ok(())
    })
}

/// Read the trailer dictionary in `quire_pdf::wire` binary form into `*out`.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_trailer_wire(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut buf = Vec::new();
        wire::encode(&Object::Dict(d.doc.trailer().clone()), &mut buf);
        *out = QuireBuffer::from_vec(buf);
        Ok(())
    })
}

/// Every existing object id, packed as little-endian `(u32 num, u32 gen)`
/// pairs (8 bytes per object) into `*out`.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_object_refs(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let ids = d.doc.object_ids();
        let mut buf = Vec::with_capacity(ids.len().saturating_mul(8));
        for id in ids {
            buf.extend_from_slice(&id.num.to_le_bytes());
            buf.extend_from_slice(&u32::from(id.generation).to_le_bytes());
        }
        *out = QuireBuffer::from_vec(buf);
        Ok(())
    })
}

/// Page `page` (1-based)'s indirect object reference into `*out_num` and
/// `*out_gen`.
///
/// # Safety
/// `doc` is a live handle; `out_num` and `out_gen` are valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_ref(
    doc: *const QuireDoc,
    page: u32,
    out_num: *mut u32,
    out_gen: *mut u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out_num = unsafe { out_ptr(out_num, "out_num") }?;
        // SAFETY: per this function's contract.
        let out_gen = unsafe { out_ptr(out_gen, "out_gen") }?;
        *out_num = 0;
        *out_gen = 0;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let idx = page_index(page)?;
        let tree = d.doc.page_tree()?;
        let p = tree
            .pages
            .get(idx)
            .ok_or_else(|| bad("page out of range"))?;
        *out_num = p.id.num;
        *out_gen = u32::from(p.id.generation);
        Ok(())
    })
}

/// Replace existing object `num generation` with the `quire_pdf::wire`
/// value at `value[0..len]`.
///
/// # Safety
/// `doc` is a live handle; `value` is valid for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_object_wire(
    doc: *mut QuireDoc,
    num: u32,
    generation: u32,
    value: *const u8,
    len: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let raw = unsafe { bytes(value, len) }?;
        let id = existing(&d.doc, num, generation)?;
        let depth = d.doc.limits().max_nesting_depth;
        let obj = wire::decode(raw, depth)?;
        d.doc.set(id, obj);
        Ok(())
    })
}

/// Add a new indirect object (generation 0) from the `quire_pdf::wire`
/// value at `value[0..len]`; writes its object number into `*out_num`.
///
/// # Safety
/// `doc` is a live handle; `value` is valid for `len` bytes; `out_num` is
/// valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_add_object_wire(
    doc: *mut QuireDoc,
    value: *const u8,
    len: usize,
    out_num: *mut u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out_num = unsafe { out_ptr(out_num, "out_num") }?;
        *out_num = 0;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let raw = unsafe { bytes(value, len) }?;
        let depth = d.doc.limits().max_nesting_depth;
        let obj = wire::decode(raw, depth)?;
        let id = d.doc.add(obj)?;
        *out_num = id.num;
        Ok(())
    })
}

/// Read stream `num generation`'s bytes into `*out`: decoded (filters
/// undone) when `decoded` is true, else raw as stored.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_stream_data(
    doc: *const QuireDoc,
    num: u32,
    generation: u32,
    decoded: bool,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let id = obj_id(num, generation)?;
        let Object::Stream(s) = d.doc.get(id)? else {
            return Err(bad("not a stream"));
        };
        let buf = if decoded {
            d.doc.decoded_alone(s)?
        } else {
            d.doc.raw(s)?.to_vec()
        };
        *out = QuireBuffer::from_vec(buf);
        Ok(())
    })
}

/// Replace (`num > 0`) or add (`num == 0`) a stream whose dictionary is
/// encoded in `quire_pdf::wire` form at `dict[0..dict_len]`. When
/// `has_data` is false, an existing stream keeps its data. When `encode`
/// is true, `data` is decoded bytes to be Flate-encoded on save (and the
/// dictionary must not set `/Filter` or `/DecodeParms`). Writes the
/// stream's object number into `*out_num`.
///
/// # Safety
/// `doc` is a live handle; `dict` is valid for `dict_len` bytes; when
/// `has_data` is true, `data` is valid for `data_len` bytes; `out_num` is
/// valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_stream_wire(
    doc: *mut QuireDoc,
    num: u32,
    generation: u32,
    dict: *const u8,
    dict_len: usize,
    data: *const u8,
    data_len: usize,
    has_data: bool,
    encode: bool,
    out_num: *mut u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out_num = unsafe { out_ptr(out_num, "out_num") }?;
        *out_num = 0;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let dict_raw = unsafe { bytes(dict, dict_len) }?;
        let depth = d.doc.limits().max_nesting_depth;
        let Object::Dict(dict) = wire::decode(dict_raw, depth)? else {
            return Err(bad("stream dictionary must be a dictionary"));
        };
        if encode && (dict.get(b"Filter").is_some() || dict.get(b"DecodeParms").is_some()) {
            return Err(bad(
                "encode can't be combined with a /Filter or /DecodeParms in the dictionary",
            ));
        }
        let id = if num == 0 {
            None
        } else {
            Some(existing(&d.doc, num, generation)?)
        };
        let stream_data = if has_data {
            // SAFETY: per this function's contract.
            let raw = unsafe { bytes(data, data_len) }?.to_vec();
            StreamData::Owned {
                bytes: raw,
                encoded: !encode,
            }
        } else if let Some(id) = id {
            match d.doc.get(id)? {
                Object::Stream(s) if !encode => s.data.clone(),
                Object::Stream(_) => return Err(bad("encode needs data")),
                _ => return Err(bad("not a stream; give the data")),
            }
        } else {
            return Err(bad("a new stream needs data"));
        };
        let obj = Object::Stream(Box::new(Stream {
            dict,
            data: stream_data,
        }));
        match id {
            Some(id) => {
                d.doc.set(id, obj);
                *out_num = id.num;
            }
            None => {
                *out_num = d.doc.add(obj)?.num;
            }
        }
        Ok(())
    })
}

/// Set or remove (`len == 0`) a caller-owned trailer entry: `"Root"`
/// (reference), `"Info"` (reference) or `"ID"` (array of two strings).
///
/// # Safety
/// `doc` is a live handle; `key` is a NUL-terminated UTF-8 string; `value`
/// is NULL (when `len == 0`) or valid for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_trailer_entry(
    doc: *mut QuireDoc,
    key: *const c_char,
    value: *const u8,
    len: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let key = unsafe { opt_str(key, "key") }?.ok_or_else(|| bad("key is NULL"))?;
        let obj = if len == 0 {
            None
        } else {
            // SAFETY: per this function's contract.
            let raw = unsafe { bytes(value, len) }?;
            let depth = d.doc.limits().max_nesting_depth;
            Some(wire::decode(raw, depth)?)
        };
        let ok = match (key.as_str(), &obj) {
            ("Root", None) => return Err(bad("/Root can't be removed")),
            ("Root" | "Info", Some(Object::Ref(_))) | ("Info" | "ID", None) => true,
            ("ID", Some(Object::Array(a))) => {
                a.len() == 2 && a.iter().all(|o| matches!(o, Object::String(_)))
            }
            ("Root" | "Info" | "ID", _) => false,
            _ => {
                return Err(bad(
                    "only /Root, /Info and /ID can be set; the writer owns the other trailer keys",
                ));
            }
        };
        if !ok {
            return Err(bad(match key.as_str() {
                "ID" => "/ID must be an array of two strings",
                _ => "/Root and /Info must be references",
            }));
        }
        let t = d.doc.trailer_mut();
        match obj {
            Some(o) => {
                t.insert(Name::from(key.as_str()), o);
            }
            None => {
                t.remove(key.as_bytes());
            }
        }
        Ok(())
    })
}
