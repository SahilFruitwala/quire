//! The reports as JSON, for bindings: camelCase names, absent values left
//! out.

use std::fmt::Write;

use super::{Integrity, SignatureReport, Signer, Trust};

/// A JSON object being written.
struct Obj<'a> {
    out: &'a mut String,
    empty: bool,
}

impl<'a> Obj<'a> {
    fn open(out: &'a mut String) -> Self {
        out.push('{');
        Obj { out, empty: true }
    }

    /// The key; the value is written next.
    fn key(&mut self, key: &str) -> &mut String {
        if !self.empty {
            self.out.push(',');
        }
        self.empty = false;
        string(self.out, key);
        self.out.push(':');
        self.out
    }

    fn str(&mut self, key: &str, v: &str) {
        string(self.key(key), v);
    }

    fn opt_str(&mut self, key: &str, v: Option<&str>) {
        if let Some(v) = v {
            self.str(key, v);
        }
    }

    fn raw(&mut self, key: &str, v: impl std::fmt::Display) {
        let _ = write!(self.key(key), "{v}");
    }

    fn opt_raw(&mut self, key: &str, v: Option<impl std::fmt::Display>) {
        if let Some(v) = v {
            self.raw(key, v);
        }
    }

    fn close(self) {
        self.out.push('}');
    }
}

fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 || matches!(c, '\u{2028}' | '\u{2029}') => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn list<T>(out: &mut String, items: &[T], mut item: impl FnMut(&mut String, &T)) {
    out.push('[');
    for (i, x) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        item(out, x);
    }
    out.push(']');
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3).saturating_mul(4));
    for chunk in data.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = (byte(0) << 16) | (byte(1) << 8) | byte(2);
        for i in 0..4usize {
            if i > chunk.len() {
                out.push('=');
            } else {
                let six = (n >> (18usize.saturating_sub(i.saturating_mul(6)))) & 63;
                out.push(char::from(A.get(six as usize).copied().unwrap_or(b'A')));
            }
        }
    }
    out
}

fn integrity(out: &mut String, v: &Integrity) {
    let mut o = Obj::open(out);
    o.str("status", v.status.as_str());
    o.opt_str("problem", v.problem.as_deref());
    o.close();
}

fn trust(out: &mut String, v: &Trust) {
    let mut o = Obj::open(out);
    o.str("status", v.status.as_str());
    o.opt_str("reason", v.reason.as_deref());
    o.opt_raw("checkedAt", v.checked_at);
    o.str("revocation", v.revocation.as_str());
    o.close();
}

fn signer(out: &mut String, v: &Signer) {
    let mut o = Obj::open(out);
    o.str("subject", &v.subject);
    o.opt_str("commonName", v.common_name.as_deref());
    o.str("issuer", &v.issuer);
    o.str("serial", &v.serial);
    o.raw("notBefore", v.not_before);
    o.raw("notAfter", v.not_after);
    o.str("sha256", &v.sha256);
    o.str("keyType", v.key_type);
    o.raw("keyBits", v.key_bits);
    o.str("certificate", &base64(&v.certificate));
    o.close();
}

fn report(out: &mut String, r: &SignatureReport) {
    let mut o = Obj::open(out);
    o.str("field", &r.field);
    o.str("kind", r.kind.as_str());
    o.opt_str("subFilter", r.sub_filter.as_deref());
    let mut c = Obj::open(o.key("claims"));
    c.opt_str("name", r.claims.name.as_deref());
    c.opt_str("reason", r.claims.reason.as_deref());
    c.opt_str("location", r.claims.location.as_deref());
    c.opt_str("contactInfo", r.claims.contact_info.as_deref());
    c.opt_str("time", r.claims.time.as_deref());
    c.close();
    integrity(o.key("integrity"), &r.integrity);
    o.raw("weak", r.weak);
    o.opt_str("digestAlgorithm", r.digest_algorithm);
    o.opt_str("signatureAlgorithm", r.signature_algorithm);
    if let Some(v) = &r.coverage {
        let mut c = Obj::open(o.key("coverage"));
        c.raw("wholeFile", v.whole_file);
        c.raw("length", v.length);
        c.close();
    }
    let mut c = Obj::open(o.key("laterChanges"));
    c.str("kind", r.later_changes.kind.as_str());
    c.opt_raw("permitted", r.later_changes.permitted);
    list(c.key("fields"), &r.later_changes.fields, |out, f| {
        string(out, f)
    });
    c.close();
    if let Some(v) = &r.certification {
        let mut c = Obj::open(o.key("certification"));
        c.str("allows", v.allows.as_str());
        c.close();
    }
    if let Some(v) = &r.signer {
        signer(o.key("signer"), v);
    }
    trust(o.key("trust"), &r.trust);
    if let Some(v) = &r.timestamp {
        let mut t = Obj::open(o.key("timestamp"));
        t.opt_raw("time", v.time);
        integrity(t.key("integrity"), &v.integrity);
        t.raw("weak", v.weak);
        trust(t.key("trust"), &v.trust);
        if let Some(s) = &v.signer {
            signer(t.key("signer"), s);
        }
        t.close();
    }
    o.opt_raw("timestampTime", r.timestamp_time);
    o.close();
}

/// The reports as a JSON array.
pub fn signatures_to_json(reports: &[SignatureReport]) -> String {
    let mut out = String::new();
    list(&mut out, reports, report);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_pads() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"h"), "aA==");
        assert_eq!(base64(b"he"), "aGU=");
        assert_eq!(base64(b"hello!"), "aGVsbG8h");
    }

    #[test]
    fn strings_are_escaped() {
        let mut s = String::new();
        string(&mut s, "a\"\\\n\u{1}\u{2028}é");
        assert_eq!(s, "\"a\\\"\\\\\\n\\u0001\\u2028é\"");
    }
}
