//! Digital signatures (D38): PAdES baseline B-B and B-T, two-step signing
//! so the private key never enters Quire.

use std::ffi::{CString, c_char};
use std::ptr;

use quire_pdf::{DigestAlgorithm, PreparedSignature, SignOptions};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, bytes, c_string, doc_mut, guard, opt_str,
    out_ptr, page_index, read_options,
};

/// `QuireSignOptions::digest` values.
pub const QUIRE_DIGEST_SHA256: u32 = 0;
pub const QUIRE_DIGEST_SHA384: u32 = 1;
pub const QUIRE_DIGEST_SHA512: u32 = 2;

/// One DER or PEM certificate in `QuireSignOptions::chain`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireCertBytes {
    pub data: *const u8,
    pub len: usize,
}

/// Options for `quire_prepare_signature`. Fill with
/// `quire_sign_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireSignOptions {
    /// `sizeof(QuireSignOptions)`, set by `quire_sign_options_init`.
    pub struct_size: usize,
    /// Existing empty signature field name, or NULL to add a new field.
    pub field: *const c_char,
    /// Name for a new field; NULL defaults to the first free `SignatureN`.
    pub new_field_name: *const c_char,
    /// 1-based page for a new field's widget. Default 1.
    pub page: u32,
    /// When true, draw a visible widget at `rect` (`[x0, y0, x1, y1]`);
    /// when false, the signature is invisible. Default false.
    pub has_rect: bool,
    pub rect: [f64; 4],
    /// Signer's certificate (DER or PEM).
    pub certificate: *const u8,
    pub certificate_len: usize,
    /// Intermediate certificates to embed (DER or PEM), signer first-up.
    pub chain: *const QuireCertBytes,
    pub chain_count: usize,
    /// A `QUIRE_DIGEST_*` value. Default `QUIRE_DIGEST_SHA256`.
    pub digest: u32,
    /// Signing time as a PDF date (`D:YYYYMMDDHHmmSSZ`), or NULL.
    pub time: *const c_char,
    /// `/Name`; NULL defaults to the certificate's common name.
    pub name: *const c_char,
    pub reason: *const c_char,
    pub location: *const c_char,
    pub contact_info: *const c_char,
    /// Bytes reserved for the CMS blob; 0 estimates automatically.
    pub contents_size: usize,
    /// Reserve room for an RFC 3161 timestamp token. Default false.
    pub timestamp: bool,
}

impl Default for QuireSignOptions {
    fn default() -> Self {
        QuireSignOptions {
            struct_size: size_of::<QuireSignOptions>(),
            field: ptr::null(),
            new_field_name: ptr::null(),
            page: 1,
            has_rect: false,
            rect: [0.0; 4],
            certificate: ptr::null(),
            certificate_len: 0,
            chain: ptr::null(),
            chain_count: 0,
            digest: QUIRE_DIGEST_SHA256,
            time: ptr::null(),
            name: ptr::null(),
            reason: ptr::null(),
            location: ptr::null(),
            contact_info: ptr::null(),
            contents_size: 0,
            timestamp: false,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_sign_options_init(opts: *mut QuireSignOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireSignOptions::default();
    }
}

/// A prepared signature waiting for its signature bytes (D38). Opaque to C.
/// Release with `quire_signature_free`.
pub struct QuirePreparedSignature {
    inner: Option<PreparedSignature>,
    digest: CString,
    key_type: CString,
}

/// Step 1 of signing (D38): prepare an incremental signature update and
/// return a `QuirePreparedSignature` handle in `*out`. Release `*out` with
/// `quire_signature_free`.
///
/// # Safety
/// `doc` is a live handle; `opts` is filled by `quire_sign_options_init`
/// with valid pointers; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_prepare_signature(
    doc: *mut QuireDoc,
    opts: *const QuireSignOptions,
    out: *mut *mut QuirePreparedSignature,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = ptr::null_mut();
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        if opts.is_null() {
            return Err(bad("opts is NULL"));
        }
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireSignOptions::default()) }?;
        // SAFETY: per this function's contract.
        let certificate = unsafe { bytes(o.certificate, o.certificate_len) }?.to_vec();
        let mut chain = Vec::with_capacity(o.chain_count);
        if o.chain_count > 0 {
            if o.chain.is_null() {
                return Err(bad("chain is NULL"));
            }
            // SAFETY: non-null and valid for `chain_count` entries per the contract.
            let entries = unsafe { std::slice::from_raw_parts(o.chain, o.chain_count) };
            for c in entries {
                // SAFETY: per the contract.
                chain.push(unsafe { bytes(c.data, c.len) }?.to_vec());
            }
        }
        let digest = match o.digest {
            QUIRE_DIGEST_SHA256 => DigestAlgorithm::Sha256,
            QUIRE_DIGEST_SHA384 => DigestAlgorithm::Sha384,
            QUIRE_DIGEST_SHA512 => DigestAlgorithm::Sha512,
            _ => return Err(bad("digest is a QUIRE_DIGEST_* value")),
        };
        let eng = SignOptions {
            // SAFETY: per this function's contract.
            field: unsafe { opt_str(o.field, "field") }?,
            // SAFETY: per this function's contract.
            new_field_name: unsafe { opt_str(o.new_field_name, "new_field_name") }?,
            page: page_index(o.page)?,
            rect: o.has_rect.then_some(o.rect),
            certificate,
            chain,
            digest,
            // SAFETY: per this function's contract.
            time: unsafe { opt_str(o.time, "time") }?,
            // SAFETY: per this function's contract.
            name: unsafe { opt_str(o.name, "name") }?,
            // SAFETY: per this function's contract.
            reason: unsafe { opt_str(o.reason, "reason") }?,
            // SAFETY: per this function's contract.
            location: unsafe { opt_str(o.location, "location") }?,
            // SAFETY: per this function's contract.
            contact_info: unsafe { opt_str(o.contact_info, "contact_info") }?,
            contents_size: (o.contents_size > 0).then_some(o.contents_size),
            timestamp: o.timestamp,
        };
        let prep = d.doc.prepare_signature(&eng)?;
        let digest_s = c_string(prep.digest_algorithm().as_str());
        let key_type_s = c_string(prep.key_type().as_str());
        *out = Box::into_raw(Box::new(QuirePreparedSignature {
            inner: Some(prep),
            digest: digest_s,
            key_type: key_type_s,
        }));
        Ok(())
    })
}

/// # Safety
/// `sig` is a live `QuirePreparedSignature` handle.
unsafe fn sig_ref<'a>(sig: *const QuirePreparedSignature) -> Result<&'a PreparedSignature> {
    // SAFETY: per the caller's contract.
    let s = unsafe { sig.as_ref() }.ok_or_else(|| bad("sig is NULL"))?;
    s.inner
        .as_ref()
        .ok_or_else(|| bad("signature already finished"))
}

/// # Safety
/// `sig` is a live `QuirePreparedSignature` handle.
unsafe fn sig_mut<'a>(sig: *mut QuirePreparedSignature) -> Result<&'a mut QuirePreparedSignature> {
    // SAFETY: per the caller's contract.
    unsafe { sig.as_mut() }.ok_or_else(|| bad("sig is NULL"))
}

/// The DER-encoded signed attributes for the caller to sign, into `*out`.
///
/// # Safety
/// `sig` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_signature_signed_attributes(
    sig: *const QuirePreparedSignature,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let p = unsafe { sig_ref(sig) }?;
        *out = QuireBuffer::from_vec(p.signed_attributes().to_vec());
        Ok(())
    })
}

/// The digest algorithm name (`"SHA-256"`, `"SHA-384"`, `"SHA-512"`), or
/// NULL if `sig` is NULL. Valid while `sig` is live.
///
/// # Safety
/// `sig` is NULL or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_signature_digest_algorithm(
    sig: *const QuirePreparedSignature,
) -> *const c_char {
    // SAFETY: per this function's contract.
    unsafe { sig.as_ref() }.map_or(ptr::null(), |s| s.digest.as_ptr())
}

/// The signer key type name (e.g. `"RSA"`, `"ECDSA"`), or NULL if `sig` is
/// NULL. Valid while `sig` is live.
///
/// # Safety
/// `sig` is NULL or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_signature_key_type(
    sig: *const QuirePreparedSignature,
) -> *const c_char {
    // SAFETY: per this function's contract.
    unsafe { sig.as_ref() }.map_or(ptr::null(), |s| s.key_type.as_ptr())
}

/// Build an RFC 3161 timestamp request for `signature[0..signature_len]`
/// into `*out`.
///
/// # Safety
/// `sig` is a live handle; `signature` is valid for `signature_len` bytes;
/// `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_signature_timestamp_request(
    sig: *mut QuirePreparedSignature,
    signature: *const u8,
    signature_len: usize,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let s = unsafe { sig_mut(sig) }?;
        let p = s
            .inner
            .as_mut()
            .ok_or_else(|| bad("signature already finished"))?;
        // SAFETY: per this function's contract.
        let raw = unsafe { bytes(signature, signature_len) }?;
        *out = QuireBuffer::from_vec(p.timestamp_request(raw)?);
        Ok(())
    })
}

/// Step 2 of signing: embed `signature` (and optional RFC 3161
/// `timestamp_response`, NULL/0 for none) and write the signed PDF bytes
/// into `*out`. Usable once per `QuirePreparedSignature`; still free `sig`
/// with `quire_signature_free`.
///
/// # Safety
/// `sig` is a live handle; `signature` is valid for `signature_len` bytes;
/// `timestamp_response` is NULL (when `timestamp_response_len == 0`) or
/// valid for `timestamp_response_len` bytes; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_signature_finish(
    sig: *mut QuirePreparedSignature,
    signature: *const u8,
    signature_len: usize,
    timestamp_response: *const u8,
    timestamp_response_len: usize,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let s = unsafe { sig_mut(sig) }?;
        // SAFETY: per this function's contract.
        let raw = unsafe { bytes(signature, signature_len) }?;
        let ts = if timestamp_response_len == 0 {
            None
        } else {
            // SAFETY: per this function's contract.
            Some(unsafe { bytes(timestamp_response, timestamp_response_len) }?)
        };
        let p = s
            .inner
            .take()
            .ok_or_else(|| bad("signature already finished"))?;
        *out = QuireBuffer::from_vec(p.finish(raw, ts)?);
        Ok(())
    })
}

/// Free a `QuirePreparedSignature`. NULL is a no-op.
///
/// # Safety
/// `sig` is NULL or a live handle from `quire_prepare_signature`, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_signature_free(sig: *mut QuirePreparedSignature) {
    if !sig.is_null() {
        // SAFETY: came from `Box::into_raw` in `quire_prepare_signature`.
        drop(unsafe { Box::from_raw(sig) });
    }
}
