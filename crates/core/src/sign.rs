//! Digital signatures (D38): PAdES baseline B-B, and B-T with a timestamp,
//! appended as an incremental update (D29) so earlier signatures stay valid.
//!
//! Signing is two steps because the private key never enters Quire:
//! 1. [`Document::prepare_signature`] writes the update with a zeroed
//!    `/Contents` placeholder, fixes `/ByteRange`, hashes the covered bytes
//!    and returns the DER signed attributes for the caller to sign.
//! 2. [`PreparedSignature::finish`] wraps the caller's raw signature (and an
//!    optional RFC 3161 timestamp) in CMS `SignedData` and writes it into
//!    the placeholder.

use crate::cms::{self, CertInfo, DigestAlgorithm, KeyType, TimestampRequest};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{fmt, glyph_width, lit, text_string, win_ansi};
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};
use crate::writer::SaveOptions;

/// Options for [`Document::prepare_signature`].
#[derive(Debug, Clone, Default)]
pub struct SignOptions {
    /// Sign this existing, empty signature field (fully qualified name).
    /// When `None`, a new field is added.
    pub field: Option<String>,
    /// Name for a new field; defaults to the first free `SignatureN`.
    pub new_field_name: Option<String>,
    /// Page (0-based) for a new field's widget.
    pub page: usize,
    /// Widget rectangle `[x1, y1, x2, y2]` for a new field. `None` or an
    /// empty rectangle makes the signature invisible.
    pub rect: Option<[f64; 4]>,
    /// Signer's certificate (DER or PEM).
    pub certificate: Vec<u8>,
    /// Intermediate certificates to embed (DER or PEM), signer first-up.
    pub chain: Vec<Vec<u8>>,
    pub digest: DigestAlgorithm,
    /// Signing time as a PDF date (`D:YYYYMMDDHHmmSSZ`), written to `/M`.
    pub time: Option<String>,
    /// `/Name`; defaults to the certificate's common name.
    pub name: Option<String>,
    pub reason: Option<String>,
    pub location: Option<String>,
    pub contact_info: Option<String>,
    /// Bytes reserved for the CMS blob. Defaults to an estimate from the
    /// certificates, plus room for a timestamp token when `timestamp` is set.
    pub contents_size: Option<usize>,
    /// A timestamp will be added: reserve room for the token.
    pub timestamp: bool,
}

/// A signature waiting for its signature value. See the module docs.
#[derive(Debug)]
pub struct PreparedSignature {
    bytes: Vec<u8>,
    /// Offset of the `<` that opens `/Contents`.
    contents_at: usize,
    /// Bytes available for the CMS blob (half the hex digits).
    capacity: usize,
    signed_attrs: Vec<u8>,
    digest: DigestAlgorithm,
    signer: CertInfo,
    chain: Vec<Vec<u8>>,
    pending_ts: Option<TimestampRequest>,
}

const PLACEHOLDER: i64 = 9_999_999_999;
const MAX_CONTENTS: usize = 1 << 20;

fn invalid(m: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.into())
}

fn name(s: &str) -> Object {
    Object::Name(Name::from(s))
}

fn nums(v: &[f64]) -> Object {
    Object::Array(v.iter().map(|x| Object::Real(*x)).collect())
}

fn pdf_text(s: &str) -> Object {
    text_string(s)
}

impl Document {
    /// Step 1 of signing: append the signature field and dictionary as an
    /// incremental update with a placeholder for the signature. The document
    /// itself is left unchanged; any edits already made are part of the
    /// update. Fails where an incremental save fails (encrypted or
    /// repaired files).
    pub fn prepare_signature(&mut self, opts: &SignOptions) -> Result<PreparedSignature> {
        let signer = cms::parse_certificate(&opts.certificate)?;
        for c in &opts.chain {
            cms::parse_certificate(c)?;
        }
        if let Some(t) = &opts.time
            && !t.starts_with("D:")
        {
            return Err(invalid(
                "signing time must be a PDF date (D:YYYYMMDDHHmmSSZ)",
            ));
        }
        let capacity = match opts.contents_size {
            Some(n) => n,
            None => {
                let certs = opts
                    .chain
                    .iter()
                    .map(Vec::len)
                    .fold(signer.der.len(), usize::saturating_add);
                certs
                    .saturating_mul(2)
                    .saturating_add(4096)
                    .saturating_add(if opts.timestamp { 12288 } else { 0 })
            }
        };
        if capacity == 0 || capacity > MAX_CONTENTS {
            return Err(invalid("contents size must be between 1 byte and 1 MB"));
        }
        // These edits are for the signature alone: undo doesn't record them.
        let history = self.history.take();
        let snap = self.snapshot();
        let result = self.write_signature_update(opts, &signer, capacity);
        self.restore(snap);
        self.history = history;
        let (bytes, contents_at) = result?;
        let (bytes, covered_digest) = finish_byte_range(bytes, contents_at, capacity, opts.digest)?;
        let signed_attrs = cms::signed_attributes(opts.digest, &covered_digest, &signer);
        Ok(PreparedSignature {
            bytes,
            contents_at,
            capacity,
            signed_attrs,
            digest: opts.digest,
            signer,
            chain: opts.chain.clone(),
            pending_ts: None,
        })
    }

    fn write_signature_update(
        &mut self,
        opts: &SignOptions,
        signer: &CertInfo,
        capacity: usize,
    ) -> Result<(Vec<u8>, usize)> {
        let display_name = opts.name.clone().or_else(|| signer.common_name.clone());
        let mut sig = Dict::new();
        sig.insert(Name::from("Type"), name("Sig"));
        sig.insert(Name::from("Filter"), name("Adobe.PPKLite"));
        sig.insert(Name::from("SubFilter"), name("ETSI.CAdES.detached"));
        sig.insert(
            Name::from("ByteRange"),
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(PLACEHOLDER),
                Object::Integer(PLACEHOLDER),
                Object::Integer(PLACEHOLDER),
            ]),
        );
        sig.insert(
            Name::from("Contents"),
            Object::String(PdfString {
                bytes: vec![0; capacity],
                hex: true,
            }),
        );
        if let Some(t) = &opts.time {
            sig.insert(
                Name::from("M"),
                Object::String(PdfString {
                    bytes: t.as_bytes().to_vec(),
                    hex: false,
                }),
            );
        }
        for (key, v) in [
            ("Name", &display_name),
            ("Reason", &opts.reason),
            ("Location", &opts.location),
            ("ContactInfo", &opts.contact_info),
        ] {
            if let Some(v) = v {
                sig.insert(Name::from(key), pdf_text(v));
            }
        }
        let sig_id = self.add(Object::Dict(sig))?;

        let mut lines = vec![format!(
            "Digitally signed by {}",
            display_name.as_deref().unwrap_or("unknown signer")
        )];
        if let Some(t) = &opts.time {
            lines.push(format!("Date: {}", readable_date(t)));
        }
        if let Some(r) = &opts.reason {
            lines.push(format!("Reason: {r}"));
        }
        if let Some(l) = &opts.location {
            lines.push(format!("Location: {l}"));
        }

        match &opts.field {
            Some(field) => self.use_existing_field(field, sig_id, &lines)?,
            None => self.add_signature_field(opts, sig_id, &lines)?,
        }
        self.set_sig_flags()?;

        let save = SaveOptions {
            incremental: true,
            ..SaveOptions::default()
        };
        let base = self.data().len();
        let bytes = self.save(&save)?;
        let contents_at = locate_placeholder(&bytes, base, capacity, sig_id)?;
        Ok((bytes, contents_at))
    }

    fn use_existing_field(&mut self, field: &str, sig_id: ObjId, lines: &[String]) -> Result<()> {
        let located = self.locate_fields();
        let f = located
            .iter()
            .find(|f| f.name == field)
            .ok_or_else(|| invalid(format!("no field named {field:?}")))?;
        let fd = self
            .get(f.id)?
            .as_dict()
            .cloned()
            .ok_or_else(|| invalid("field is not a dictionary"))?;
        let ft = self.inherited_name(f.id, b"FT");
        if ft.as_deref() != Some(b"Sig") {
            return Err(invalid(format!("field {field:?} is not a signature field")));
        }
        if fd.get(b"V").is_some_and(|v| !matches!(v, Object::Null)) {
            return Err(invalid(format!("field {field:?} is already signed")));
        }
        let mut fd = fd;
        fd.insert(Name::from("V"), Object::Ref(sig_id));
        self.set(f.id, Object::Dict(fd));
        for &w in &f.widgets {
            let Some(mut wd) = self.get(w)?.as_dict().cloned() else {
                continue;
            };
            let rect = match self.get_key(&wd, b"Rect") {
                Ok(Object::Array(r)) => r.iter().filter_map(num).collect::<Vec<f64>>(),
                _ => Vec::new(),
            };
            if let [x1, y1, x2, y2] = rect[..] {
                let ap = self.signature_appearance([x1, y1, x2, y2], lines)?;
                let mut apd = Dict::new();
                apd.insert(Name::from("N"), Object::Ref(ap));
                wd.insert(Name::from("AP"), Object::Dict(apd));
                self.set(w, Object::Dict(wd));
            }
        }
        Ok(())
    }

    fn inherited_name(&self, id: ObjId, key: &[u8]) -> Option<Vec<u8>> {
        let mut at = id;
        for _ in 0..64 {
            let d = self.get(at).ok()?.as_dict()?;
            if let Ok(Object::Name(n)) = self.get_key(d, key) {
                return Some(n.as_bytes().to_vec());
            }
            at = d.get(b"Parent").and_then(Object::as_ref_id)?;
        }
        None
    }

    fn add_signature_field(
        &mut self,
        opts: &SignOptions,
        sig_id: ObjId,
        lines: &[String],
    ) -> Result<()> {
        let pg = self
            .page_tree()?
            .pages
            .get(opts.page)
            .cloned()
            .ok_or_else(|| invalid("page index out of range"))?;
        let existing: Vec<String> = self
            .locate_fields()
            .iter()
            .map(|f| f.name.clone())
            .collect();
        let field_name = match &opts.new_field_name {
            Some(n) if existing.contains(n) => {
                return Err(invalid(format!("a field named {n:?} already exists")));
            }
            Some(n) if n.is_empty() || n.contains('.') => {
                return Err(invalid("field name must be non-empty and contain no '.'"));
            }
            Some(n) => n.clone(),
            None => (1..)
                .map(|i| format!("Signature{i}"))
                .find(|n| !existing.contains(n))
                .unwrap_or_default(),
        };
        let rect = opts.rect.unwrap_or([0.0; 4]);
        if !rect.iter().all(|v| v.is_finite()) {
            return Err(invalid("rectangle numbers must be finite"));
        }
        let rect = [
            rect[0].min(rect[2]),
            rect[1].min(rect[3]),
            rect[0].max(rect[2]),
            rect[1].max(rect[3]),
        ];
        let mut w = Dict::new();
        w.insert(Name::from("Type"), name("Annot"));
        w.insert(Name::from("Subtype"), name("Widget"));
        w.insert(Name::from("FT"), name("Sig"));
        w.insert(Name::from("T"), pdf_text(&field_name));
        w.insert(Name::from("V"), Object::Ref(sig_id));
        // Print + Locked.
        w.insert(Name::from("F"), Object::Integer(4 | 128));
        w.insert(Name::from("P"), Object::Ref(pg.id));
        w.insert(Name::from("Rect"), nums(&rect));
        let ap = self.signature_appearance(rect, lines)?;
        let mut apd = Dict::new();
        apd.insert(Name::from("N"), Object::Ref(ap));
        w.insert(Name::from("AP"), Object::Dict(apd));
        let wid = self.add(Object::Dict(w))?;

        // Page /Annots.
        let Some(mut pd) = self.get(pg.id)?.as_dict().cloned() else {
            return Err(Error::new(ErrorKind::Internal, "page is not a dictionary"));
        };
        match pd.get(b"Annots") {
            Some(Object::Ref(r)) => {
                let r = *r;
                let mut a = match self.get(r)? {
                    Object::Array(a) => a.clone(),
                    _ => Vec::new(),
                };
                a.push(Object::Ref(wid));
                self.set(r, Object::Array(a));
            }
            Some(Object::Array(a)) => {
                let mut a = a.clone();
                a.push(Object::Ref(wid));
                pd.insert(Name::from("Annots"), Object::Array(a));
                self.set(pg.id, Object::Dict(pd));
            }
            _ => {
                pd.insert(Name::from("Annots"), Object::Array(vec![Object::Ref(wid)]));
                self.set(pg.id, Object::Dict(pd));
            }
        }

        // AcroForm /Fields.
        self.edit_acroform(|doc, acro| {
            match acro.get(b"Fields") {
                Some(Object::Ref(r)) => {
                    let r = *r;
                    let mut a = match doc.get(r)? {
                        Object::Array(a) => a.clone(),
                        _ => Vec::new(),
                    };
                    a.push(Object::Ref(wid));
                    doc.set(r, Object::Array(a));
                }
                Some(Object::Array(a)) => {
                    let mut a = a.clone();
                    a.push(Object::Ref(wid));
                    acro.insert(Name::from("Fields"), Object::Array(a));
                }
                _ => {
                    acro.insert(Name::from("Fields"), Object::Array(vec![Object::Ref(wid)]));
                }
            }
            Ok(())
        })
    }

    fn set_sig_flags(&mut self) -> Result<()> {
        self.edit_acroform(|_, acro| {
            // SignaturesExist | AppendOnly
            let old = match acro.get(b"SigFlags") {
                Some(Object::Integer(i)) => *i,
                _ => 0,
            };
            acro.insert(Name::from("SigFlags"), Object::Integer(old | 3));
            Ok(())
        })
    }

    /// Edit the catalog's `/AcroForm`, creating it when missing.
    fn edit_acroform(
        &mut self,
        f: impl FnOnce(&mut Document, &mut Dict) -> Result<()>,
    ) -> Result<()> {
        let root = self
            .trailer()
            .get(b"Root")
            .and_then(Object::as_ref_id)
            .ok_or_else(|| Error::new(ErrorKind::Internal, "no catalog reference"))?;
        let mut cat = self.catalog()?.clone();
        match cat.get(b"AcroForm") {
            Some(Object::Ref(a)) => {
                let a = *a;
                let mut acro = self.get(a)?.as_dict().cloned().unwrap_or_default();
                f(self, &mut acro)?;
                self.set(a, Object::Dict(acro));
            }
            Some(Object::Dict(acro)) => {
                let mut acro = acro.clone();
                f(self, &mut acro)?;
                cat.insert(Name::from("AcroForm"), Object::Dict(acro));
                self.set(root, Object::Dict(cat));
            }
            _ => {
                let mut acro = Dict::new();
                f(self, &mut acro)?;
                let id = self.add(Object::Dict(acro))?;
                cat.insert(Name::from("AcroForm"), Object::Ref(id));
                self.set(root, Object::Dict(cat));
            }
        }
        Ok(())
    }

    /// A form XObject for the widget: a thin border and the text lines,
    /// sized to fit. An empty rectangle gets an empty appearance.
    fn signature_appearance(&mut self, rect: [f64; 4], lines: &[String]) -> Result<ObjId> {
        let w = (rect[2] - rect[0]).abs();
        let h = (rect[3] - rect[1]).abs();
        let mut d = Dict::new();
        d.insert(Name::from("Type"), name("XObject"));
        d.insert(Name::from("Subtype"), name("Form"));
        d.insert(Name::from("BBox"), nums(&[0.0, 0.0, w, h]));
        let mut body = String::new();
        if w > 1.0 && h > 1.0 && !lines.is_empty() {
            let encoded: Vec<Vec<u8>> = lines.iter().map(|l| win_ansi(l).0).collect();
            let pad = (h.min(w) * 0.06).clamp(1.0, 6.0);
            let widest = encoded
                .iter()
                .map(|e| e.iter().map(|c| glyph_width(*c, false)).sum::<f64>() / 1000.0)
                .fold(0.0, f64::max)
                .max(0.01);
            let n = encoded.len() as f64;
            let size = ((h - 2.0 * pad) / (n * 1.2))
                .min((w - 2.0 * pad) / widest)
                .clamp(1.0, 12.0);
            body.push_str(&format!(
                "q 0.2 0.3 0.6 RG 0.75 w 0.5 0.5 {} {} re S Q\n",
                fmt(w - 1.0),
                fmt(h - 1.0)
            ));
            body.push_str(&format!("BT /Helv {} Tf 0 g\n", fmt(size)));
            let mut y = h - pad - size;
            for e in &encoded {
                body.push_str(&format!(
                    "1 0 0 1 {} {} Tm ({}) Tj\n",
                    fmt(pad),
                    fmt(y),
                    lit(e)
                ));
                y -= size * 1.2;
            }
            body.push_str("ET\n");
            let mut font = Dict::new();
            font.insert(Name::from("Type"), name("Font"));
            font.insert(Name::from("Subtype"), name("Type1"));
            font.insert(Name::from("BaseFont"), name("Helvetica"));
            font.insert(Name::from("Encoding"), name("WinAnsiEncoding"));
            let mut fonts = Dict::new();
            fonts.insert(Name::from("Helv"), Object::Dict(font));
            let mut res = Dict::new();
            res.insert(Name::from("Font"), Object::Dict(fonts));
            d.insert(Name::from("Resources"), Object::Dict(res));
        }
        self.add(Object::Stream(Box::new(Stream {
            dict: d,
            data: StreamData::Owned {
                bytes: body.into_bytes(),
                encoded: false,
            },
        })))
    }
}

impl PreparedSignature {
    /// The DER `SignedAttributes` to sign. With WebCrypto, pass these bytes
    /// to `crypto.subtle.sign` as they are: it hashes them itself.
    pub fn signed_attributes(&self) -> &[u8] {
        &self.signed_attrs
    }

    pub fn digest_algorithm(&self) -> DigestAlgorithm {
        self.digest
    }

    pub fn key_type(&self) -> KeyType {
        self.signer.key_type
    }

    /// An RFC 3161 `TimeStampReq` for `signature` (the value the signer
    /// returned). Send it to a TSA (`Content-Type:
    /// application/timestamp-query`) and pass the response to [`finish`].
    ///
    /// [`finish`]: PreparedSignature::finish
    pub fn timestamp_request(&mut self, signature: &[u8]) -> Result<Vec<u8>> {
        let value = cms::signature_value(self.signer.key_type, signature)?;
        let req = cms::timestamp_request(self.digest, &value);
        let bytes = req.request.clone();
        self.pending_ts = Some(req);
        Ok(bytes)
    }

    /// Step 2: embed the signature, and the TSA response when given, and
    /// return the signed file.
    pub fn finish(self, signature: &[u8], timestamp_response: Option<&[u8]>) -> Result<Vec<u8>> {
        let token = match timestamp_response {
            None => None,
            Some(resp) => {
                let req = match &self.pending_ts {
                    Some(r) => r,
                    None => {
                        return Err(invalid(
                            "call timestamp_request before passing a timestamp response",
                        ));
                    }
                };
                let value = cms::signature_value(self.signer.key_type, signature)?;
                // The request must have been made for this signature.
                let again = cms::timestamp_request(self.digest, &value);
                if again.request != req.request {
                    return Err(invalid(
                        "the timestamp request was made for a different signature",
                    ));
                }
                Some(req.token(resp)?)
            }
        };
        let blob = cms::signed_data(
            self.digest,
            &self.signer,
            &self.chain,
            &self.signed_attrs,
            signature,
            token.as_deref(),
        )?;
        if blob.len() > self.capacity {
            return Err(Error::new(
                ErrorKind::InvalidArgument,
                format!(
                    "signature needs {} bytes but {} were reserved; sign again with a larger contents size",
                    blob.len(),
                    self.capacity
                ),
            ));
        }
        let mut out = self.bytes;
        let start = self.contents_at.saturating_add(1);
        let hex = out
            .get_mut(start..start.saturating_add(blob.len().saturating_mul(2)))
            .ok_or_else(|| Error::new(ErrorKind::Internal, "placeholder out of range"))?;
        for (pair, b) in hex.as_chunks_mut::<2>().0.iter_mut().zip(&blob) {
            pair.copy_from_slice(&hex_byte(*b));
        }
        Ok(out)
    }
}

fn hex_byte(b: u8) -> [u8; 2] {
    const D: &[u8; 16] = b"0123456789ABCDEF";
    [
        D.get(usize::from(b >> 4)).copied().unwrap_or(b'0'),
        D.get(usize::from(b & 15)).copied().unwrap_or(b'0'),
    ]
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

/// `D:20261112093000Z` → `2026-11-12 09:30:00 UTC`; anything else as is.
fn readable_date(t: &str) -> String {
    let d = t.trim_start_matches("D:");
    let digits: String = d.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() < 12 {
        return t.to_owned();
    }
    let part = |a: usize, b: usize| digits.get(a..b).unwrap_or("00");
    let rest = d.get(digits.len()..).unwrap_or("");
    let zone = match rest {
        "" | "Z" => "UTC".to_owned(),
        z => z.replace('\'', ""),
    };
    format!(
        "{}-{}-{} {}:{}:{} {zone}",
        part(0, 4),
        part(4, 6),
        part(6, 8),
        part(8, 10),
        part(10, 12),
        if digits.len() >= 14 {
            part(12, 14)
        } else {
            "00"
        }
    )
}

/// The offset of the signature dictionary's zeroed `/Contents` in the
/// appended update.
fn locate_placeholder(bytes: &[u8], base: usize, capacity: usize, sig: ObjId) -> Result<usize> {
    let lost = || Error::new(ErrorKind::Internal, "signature placeholder not found");
    let header = format!("{} {} obj", sig.num, sig.generation);
    let tail = bytes.get(base..).ok_or_else(lost)?;
    let obj_at = find(tail, header.as_bytes()).ok_or_else(lost)?;
    let obj = tail.get(obj_at..).ok_or_else(lost)?;
    let obj_end = find(obj, b"endobj").ok_or_else(lost)?;
    let obj = obj.get(..obj_end).ok_or_else(lost)?;
    let mut placeholder = Vec::with_capacity(capacity.saturating_mul(2).saturating_add(2));
    placeholder.push(b'<');
    placeholder.resize(capacity.saturating_mul(2).saturating_add(1), b'0');
    placeholder.push(b'>');
    let at = find(obj, &placeholder).ok_or_else(lost)?;
    Ok(base.saturating_add(obj_at).saturating_add(at))
}

/// Patch `/ByteRange` (same width, space-padded) and hash the covered
/// bytes.
fn finish_byte_range(
    mut bytes: Vec<u8>,
    contents_at: usize,
    capacity: usize,
    digest: DigestAlgorithm,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let lost = || Error::new(ErrorKind::Internal, "byte range placeholder not found");
    let contents_end = contents_at
        .saturating_add(capacity.saturating_mul(2))
        .saturating_add(2);
    let total = bytes.len();
    let ph = format!("[0 {PLACEHOLDER} {PLACEHOLDER} {PLACEHOLDER}]");
    // The dictionary was written just before /Contents' value or just
    // after it; search the object around the placeholder.
    let from = contents_at.saturating_sub(4096);
    let to = contents_end.saturating_add(4096).min(total);
    let window = bytes.get(from..to).ok_or_else(lost)?;
    let at = from.saturating_add(find(window, ph.as_bytes()).ok_or_else(lost)?);
    let range = format!(
        "[0 {} {} {}",
        contents_at,
        contents_end,
        total.saturating_sub(contents_end)
    );
    let mut patched = range.into_bytes();
    if patched.len() >= ph.len() {
        return Err(Error::new(
            ErrorKind::InvalidArgument,
            "file too large to sign",
        ));
    }
    patched.resize(ph.len().saturating_sub(1), b' ');
    patched.push(b']');
    bytes
        .get_mut(at..at.saturating_add(ph.len()))
        .ok_or_else(lost)?
        .copy_from_slice(&patched);
    let before = bytes.get(..contents_at).ok_or_else(lost)?;
    let after = bytes.get(contents_end..).ok_or_else(lost)?;
    let hash = digest.digest(&[before, after]);
    Ok((bytes, hash))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}
