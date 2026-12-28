//! The optional signature verification module (D279): `verify_signatures`
//! for JavaScript, which the core WASM package leaves out to stay within its
//! size budget (D6). It shares no memory with the core: file bytes and
//! certificates come in, the reports go out as JSON.

use std::fmt::Write;

use quire_pdf::{
    Error, ErrorKind, LimitKind, VerifyOptions, signatures_to_json, verify_signatures,
};
use wasm_bindgen::prelude::*;

/// The reports for `data` as `signatures_to_json` writes them. `roots` holds
/// the certificates (DER or PEM) back to back, `root_lens` their lengths, and
/// so for `intermediates`. `at` is in Unix seconds. An error is thrown as the
/// JSON string the core package throws, `{"code", "msg", ...}`.
#[wasm_bindgen(js_name = verifySignatures)]
pub fn verify(
    data: &[u8],
    password: Option<String>,
    roots: &[u8],
    root_lens: &[u32],
    intermediates: &[u8],
    intermediate_lens: &[u32],
    at: f64,
) -> Result<String, JsValue> {
    // Saturating; JavaScript passes a whole number of a valid `Date`.
    #[allow(clippy::cast_possible_truncation)]
    let at = at as i64;
    let opts = VerifyOptions {
        password,
        roots: split(roots, root_lens).map_err(js_err)?,
        intermediates: split(intermediates, intermediate_lens).map_err(js_err)?,
        at: Some(at),
        ..VerifyOptions::default()
    };
    let reports = verify_signatures(data, &opts).map_err(js_err)?;
    Ok(signatures_to_json(&reports))
}

fn split(mut data: &[u8], lens: &[u32]) -> Result<Vec<Vec<u8>>, Error> {
    lens.iter()
        .map(|&n| {
            let (head, tail) = data
                .split_at_checked(n as usize)
                .ok_or_else(|| Error::new(ErrorKind::InvalidArgument, "bad certificate lengths"))?;
            data = tail;
            Ok(head.to_vec())
        })
        .collect()
}

/// The JSON error of `crates/wasm` (D17), which `js/signatures-common.js`
/// turns into an `Error` with a `code`.
fn js_err(e: Error) -> JsValue {
    let code = match (e.code, e.kind) {
        (Some(c), _) => c.as_str().to_string(),
        (None, ErrorKind::Syntax) => "syntax".into(),
        (None, ErrorKind::Xref) => "xref".into(),
        (None, ErrorKind::Unsupported) => "unsupported".into(),
        (None, ErrorKind::Encrypted) => "encrypted".into(),
        (None, ErrorKind::Password) => "password".into(),
        (None, ErrorKind::InvalidArgument) => "invalid-argument".into(),
        (None, ErrorKind::Internal) => "internal".into(),
        (None, ErrorKind::Limit(k)) => format!(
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
    };
    let mut s = String::from("{\"code\":");
    json_str(&mut s, &code);
    s.push_str(",\"msg\":");
    json_str(&mut s, e.message());
    if let Some(id) = e.obj {
        let _ = write!(s, ",\"objId\":[{},{}]", id.num, id.generation);
    }
    if let Some(o) = e.offset {
        let _ = write!(s, ",\"offset\":{o}");
    }
    s.push('}');
    JsValue::from_str(&s)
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
