//! Document metadata (D54, #128): the trailer `/Info` dictionary and the
//! catalog's XMP `/Metadata` stream.
//!
//! Reading prefers `/Info` and falls back to XMP for a field `/Info` lacks.
//! Writing replaces the managed `/Info` keys (other keys stay) and, when the
//! document already has an XMP packet, rewrites the matching XMP properties
//! so the two agree. Everything else in the packet (PDF/A identification,
//! custom schemas, padding) is kept. No packet is created where none was.
//!
//! Dates are ISO 8601 strings (`2024-05-01T10:20:30+02:00`, `Z` for UTC,
//! any trailing part may be left out) on both sides of the API.

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{decode_text, text_string};
use crate::object::{Dict, Name, Object, PdfString, Stream, StreamData};

/// Document metadata. `None` means the field is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    /// ISO 8601.
    pub creation_date: Option<String>,
    /// ISO 8601.
    pub mod_date: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// `rdf:Alt` with an `x-default` item.
    Alt,
    /// `rdf:Seq` with one item.
    Seq,
    Simple,
}

/// Info key, XMP property, its XMP shape and whether it holds a date.
const FIELDS: [(&str, &str, Shape, bool); 8] = [
    ("Title", "dc:title", Shape::Alt, false),
    ("Author", "dc:creator", Shape::Seq, false),
    ("Subject", "dc:description", Shape::Alt, false),
    ("Keywords", "pdf:Keywords", Shape::Simple, false),
    ("Creator", "xmp:CreatorTool", Shape::Simple, false),
    ("Producer", "pdf:Producer", Shape::Simple, false),
    ("CreationDate", "xmp:CreateDate", Shape::Simple, true),
    ("ModDate", "xmp:ModifyDate", Shape::Simple, true),
];

impl Metadata {
    fn slots(&self) -> [&Option<String>; 8] {
        [
            &self.title,
            &self.author,
            &self.subject,
            &self.keywords,
            &self.creator,
            &self.producer,
            &self.creation_date,
            &self.mod_date,
        ]
    }

    fn slots_mut(&mut self) -> [&mut Option<String>; 8] {
        [
            &mut self.title,
            &mut self.author,
            &mut self.subject,
            &mut self.keywords,
            &mut self.creator,
            &mut self.producer,
            &mut self.creation_date,
            &mut self.mod_date,
        ]
    }
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidArgument, msg.into())
}

impl Document {
    /// The document's metadata, from `/Info` with XMP filling any gaps.
    /// An unreadable `/Info` or packet is treated as absent.
    pub fn metadata(&self) -> Result<Metadata> {
        let mut m = Metadata::default();
        let info = self.info_dict();
        let xmp = self.xmp_text();
        for (slot, (key, prop, shape, date)) in m.slots_mut().into_iter().zip(FIELDS) {
            let from_info = info
                .as_ref()
                .and_then(|d| d.get(key.as_bytes()))
                .and_then(|o| self.resolve(o).ok())
                .and_then(|o| match o {
                    Object::String(s) => Some(decode_text(&s.bytes)),
                    _ => None,
                })
                .map(|s| {
                    if date {
                        pdf_date_to_iso(&s).unwrap_or(s)
                    } else {
                        s
                    }
                });
            *slot = from_info
                .or_else(|| xmp.as_deref().and_then(|x| xmp_get(x, prop, shape)))
                .filter(|s| !s.is_empty());
        }
        Ok(m)
    }

    /// Replace the metadata: each `Some` field is set and each `None`
    /// removed, in `/Info` and in the XMP packet if there is one. Other
    /// `/Info` keys are kept. Dates must be ISO 8601.
    pub fn set_metadata(&mut self, m: &Metadata) -> Result<()> {
        let mut pdf_dates: [Option<String>; 2] = [None, None];
        for (i, d) in [&m.creation_date, &m.mod_date].into_iter().enumerate() {
            if let Some(d) = d {
                let p = iso_to_pdf_date(d)
                    .ok_or_else(|| invalid(format!("not an ISO 8601 date: {d:?}")))?;
                if let Some(slot) = pdf_dates.get_mut(i) {
                    *slot = Some(p);
                }
            }
        }
        let mut info = self.info_dict().unwrap_or_default();
        for (i, (value, (key, _, _, date))) in m.slots().into_iter().zip(FIELDS).enumerate() {
            match value {
                None => {
                    info.remove(key.as_bytes());
                }
                Some(v) => {
                    let obj = if date {
                        let p = pdf_dates
                            .get(i.saturating_sub(6))
                            .cloned()
                            .flatten()
                            .unwrap_or_default();
                        Object::String(PdfString {
                            bytes: p.into_bytes(),
                            hex: false,
                        })
                    } else {
                        text_string(v)
                    };
                    info.insert(Name::new(key.as_bytes()), obj);
                }
            }
        }
        match self.trailer().get(b"Info").and_then(Object::as_ref_id) {
            Some(id) => self.set(id, Object::Dict(info)),
            None => {
                let id = self.add(Object::Dict(info))?;
                self.trailer_mut()
                    .insert(Name::from("Info"), Object::Ref(id));
            }
        }
        self.sync_xmp(m)
    }

    /// `/Info` as a dictionary, if it resolves to one.
    fn info_dict(&self) -> Option<Dict> {
        let o = self.trailer().get(b"Info")?;
        self.resolve(o).ok()?.as_dict().cloned()
    }

    /// The catalog's `/Metadata` stream, decoded as UTF-8.
    fn xmp_text(&self) -> Option<String> {
        let o = self.catalog().ok()?.get(b"Metadata")?;
        let Object::Stream(s) = self.resolve(o).ok()? else {
            return None;
        };
        let bytes = self.decoded(s).ok()?;
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        String::from_utf8(bytes.to_vec()).ok()
    }

    fn sync_xmp(&mut self, m: &Metadata) -> Result<()> {
        let Some(o) = self.catalog()?.get(b"Metadata").cloned() else {
            return Ok(());
        };
        let Some(text) = self.xmp_text() else {
            // Present but unreadable (or not UTF-8): leave it alone rather
            // than guess; `/Info` still carries the new values.
            return Ok(());
        };
        let packet = xmp_rewrite(&text, m).unwrap_or_else(|| xmp_fresh(m));
        let mut dict = match self.resolve(&o)? {
            Object::Stream(s) => s.dict.clone(),
            _ => Dict::new(),
        };
        for k in [&b"Length"[..], b"Filter", b"DecodeParms", b"DL"] {
            dict.remove(k);
        }
        dict.insert(Name::from("Type"), Object::Name(Name::from("Metadata")));
        dict.insert(Name::from("Subtype"), Object::Name(Name::from("XML")));
        let stream = Object::Stream(Box::new(Stream {
            dict,
            data: StreamData::Owned {
                bytes: packet.into_bytes(),
                encoded: false,
            },
        }));
        match o.as_ref_id() {
            Some(id) => self.set(id, stream),
            None => {
                let id = self.add(stream)?;
                let root = self
                    .xref()
                    .root()
                    .ok_or_else(|| Error::new(ErrorKind::Xref, "trailer has no /Root"))?;
                let mut cat = self.catalog()?.clone();
                cat.insert(Name::from("Metadata"), Object::Ref(id));
                self.set(root, Object::Dict(cat));
            }
        }
        Ok(())
    }
}

// ---- dates ----------------------------------------------------------------

fn digits(s: &str, at: usize, n: usize) -> Option<u32> {
    let part = s.get(at..at.saturating_add(n))?;
    if part.bytes().all(|b| b.is_ascii_digit()) {
        part.parse().ok()
    } else {
        None
    }
}

/// `D:YYYYMMDDHHmmSSOHH'mm'` (every part after the year optional) to ISO
/// 8601. None when the year is unreadable.
pub(crate) fn pdf_date_to_iso(s: &str) -> Option<String> {
    let s = s.trim();
    let s = s.strip_prefix("D:").unwrap_or(s);
    let year = digits(s, 0, 4)?;
    let mut out = format!("{year:04}");
    let mut at = 4;
    for (sep, max) in [('-', 12), ('-', 31)] {
        match digits(s, at, 2) {
            Some(v) if (1..=max).contains(&v) => {
                out.push(sep);
                out.push_str(&format!("{v:02}"));
                at = at.saturating_add(2);
            }
            _ => return Some(out),
        }
    }
    let Some(h) = digits(s, at, 2).filter(|h| *h < 24) else {
        return Some(out);
    };
    let min = digits(s, at.saturating_add(2), 2)
        .filter(|m| *m < 60)
        .unwrap_or(0);
    out.push_str(&format!("T{h:02}:{min:02}"));
    at = at.saturating_add(if digits(s, at.saturating_add(2), 2).is_some() {
        4
    } else {
        2
    });
    if let Some(sec) = digits(s, at, 2).filter(|v| *v < 60) {
        out.push_str(&format!(":{sec:02}"));
        at = at.saturating_add(2);
    } else {
        out.push_str(":00");
    }
    match s.as_bytes().get(at) {
        Some(b'Z') => out.push('Z'),
        Some(&c @ (b'+' | b'-')) => {
            let rest: String = s
                .get(at.saturating_add(1)..)?
                .chars()
                .filter(char::is_ascii_digit)
                .collect();
            let oh = digits(&rest, 0, 2).filter(|v| *v < 24);
            if let Some(oh) = oh {
                let om = digits(&rest, 2, 2).filter(|v| *v < 60).unwrap_or(0);
                out.push_str(&format!("{}{oh:02}:{om:02}", c as char));
            }
        }
        _ => {}
    }
    Some(out)
}

/// ISO 8601 (`YYYY[-MM[-DD[THH:MM[:SS[.fff]]]]][Z|±HH:MM]`) to a PDF date.
pub(crate) fn iso_to_pdf_date(s: &str) -> Option<String> {
    let s = s.trim();
    let year = digits(s, 0, 4)?;
    let mut out = format!("D:{year:04}");
    let mut at = 4;
    let b = s.as_bytes();
    for max in [12, 31] {
        if b.get(at) != Some(&b'-') {
            return (at == s.len()).then_some(out);
        }
        let v = digits(s, at.saturating_add(1), 2).filter(|v| (1..=max).contains(v))?;
        out.push_str(&format!("{v:02}"));
        at = at.saturating_add(3);
    }
    if at == s.len() {
        return Some(out);
    }
    if !matches!(b.get(at), Some(b'T' | b't' | b' ')) {
        return None;
    }
    let h = digits(s, at.saturating_add(1), 2).filter(|v| *v < 24)?;
    if b.get(at.saturating_add(3)) != Some(&b':') {
        return None;
    }
    let m = digits(s, at.saturating_add(4), 2).filter(|v| *v < 60)?;
    out.push_str(&format!("{h:02}{m:02}"));
    at = at.saturating_add(6);
    if b.get(at) == Some(&b':') {
        let sec = digits(s, at.saturating_add(1), 2).filter(|v| *v < 61)?;
        out.push_str(&format!("{:02}", sec.min(59)));
        at = at.saturating_add(3);
        if b.get(at) == Some(&b'.') {
            at = at.saturating_add(1);
            while b.get(at).is_some_and(u8::is_ascii_digit) {
                at = at.saturating_add(1);
            }
        }
    } else {
        out.push_str("00");
    }
    match b.get(at) {
        None => Some(out),
        Some(b'Z' | b'z') if at.saturating_add(1) == s.len() => Some(out + "Z"),
        Some(&c @ (b'+' | b'-')) => {
            let oh = digits(s, at.saturating_add(1), 2).filter(|v| *v < 24)?;
            let (om, end) = if b.get(at.saturating_add(3)) == Some(&b':') {
                (digits(s, at.saturating_add(4), 2)?, at.saturating_add(6))
            } else if let Some(om) = digits(s, at.saturating_add(3), 2) {
                (om, at.saturating_add(5))
            } else {
                (0, at.saturating_add(3))
            };
            (om < 60 && end == s.len()).then(|| format!("{out}{}{oh:02}'{om:02}'", c as char))
        }
        _ => None,
    }
}

// ---- XMP ------------------------------------------------------------------

fn xml_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(rest.get(..i).unwrap_or(""));
        rest = rest.get(i..).unwrap_or("");
        let end = rest.find(';').filter(|e| *e <= 10);
        let ent = end.and_then(|e| rest.get(1..e));
        let ch = match ent {
            Some("amp") => Some('&'),
            Some("lt") => Some('<'),
            Some("gt") => Some('>'),
            Some("quot") => Some('"'),
            Some("apos") => Some('\''),
            Some(e) if e.starts_with("#x") || e.starts_with("#X") => e
                .get(2..)
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .and_then(char::from_u32),
            Some(e) if e.starts_with('#') => e
                .get(1..)
                .and_then(|d| d.parse().ok())
                .and_then(char::from_u32),
            _ => None,
        };
        match (ch, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = rest.get(e.saturating_add(1)..).unwrap_or("");
            }
            _ => {
                out.push('&');
                rest = rest.get(1..).unwrap_or("");
            }
        }
    }
    out.push_str(rest);
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// Byte offset of the next start tag `<name` (followed by space, `>` or
/// `/`) at or after `from`.
fn find_start(x: &str, name: &str, from: usize) -> Option<usize> {
    let pat = format!("<{name}");
    let mut at = from;
    loop {
        let i = at.saturating_add(x.get(at..)?.find(&pat)?);
        let after = x.as_bytes().get(i.saturating_add(pat.len()));
        if matches!(after, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            return Some(i);
        }
        at = i.saturating_add(pat.len());
    }
}

/// Span of the element starting at `start`: (end of start tag, start of
/// end tag, end of element). Self-closing elements have no content.
fn element_span(x: &str, name: &str, start: usize) -> Option<(usize, usize, usize)> {
    let gt = start.saturating_add(x.get(start..)?.find('>')?);
    if x.as_bytes().get(gt.checked_sub(1)?) == Some(&b'/') {
        return Some((
            gt.saturating_add(1),
            gt.saturating_add(1),
            gt.saturating_add(1),
        ));
    }
    let close = format!("</{name}>");
    let c = gt.saturating_add(x.get(gt..)?.find(&close)?);
    Some((gt.saturating_add(1), c, c.saturating_add(close.len())))
}

/// Value of attribute `name` in the start tag `tag`.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut at: usize = 0;
    loop {
        let i = at.saturating_add(tag.get(at..)?.find(name)?);
        at = i.saturating_add(name.len());
        let before = tag.as_bytes().get(i.checked_sub(1)?);
        if !matches!(before, Some(b' ' | b'\t' | b'\r' | b'\n')) {
            continue;
        }
        let rest = tag.get(at..)?.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let q = rest.chars().next()?;
        if q != '"' && q != '\'' {
            continue;
        }
        let body = rest.get(1..)?;
        return body.find(q).and_then(|e| body.get(..e));
    }
}

/// Read one property from the packet: element form (simple text or first
/// `rdf:li`, preferring `x-default`) or attribute form on a description.
fn xmp_get(x: &str, prop: &str, shape: Shape) -> Option<String> {
    if let Some(s) = find_start(x, prop, 0) {
        let (a, b, _) = element_span(x, prop, s)?;
        let inner = x.get(a..b)?;
        if shape == Shape::Simple && !inner.contains('<') {
            return Some(xml_unescape(inner.trim()));
        }
        let mut best: Option<String> = None;
        let mut at: usize = 0;
        while let Some(li) = find_start(inner, "rdf:li", at) {
            let (la, lb, le) = element_span(inner, "rdf:li", li)?;
            let text = xml_unescape(inner.get(la..lb)?.trim());
            let tag = inner.get(li..la)?;
            if attr(tag, "xml:lang") == Some("x-default") {
                return Some(text);
            }
            best.get_or_insert(text);
            at = le;
        }
        return best.or_else(|| (!inner.contains('<')).then(|| xml_unescape(inner.trim())));
    }
    let mut at: usize = 0;
    while let Some(d) = find_start(x, "rdf:Description", at) {
        let gt = d.saturating_add(x.get(d..)?.find('>')?);
        if let Some(v) = attr(x.get(d..gt)?, prop) {
            return Some(xml_unescape(v));
        }
        at = gt;
    }
    None
}

fn xmp_value(m: &Metadata) -> Vec<(&'static str, Shape, String)> {
    m.slots()
        .into_iter()
        .zip(FIELDS)
        .filter_map(|(v, (_, prop, shape, date))| {
            let v = v.as_ref()?;
            // Dates were checked by `set_metadata`; normalise to the form
            // ISO 8601 parsing produced.
            let v = if date {
                iso_to_pdf_date(v)
                    .and_then(|p| pdf_date_to_iso(&p))
                    .unwrap_or_else(|| v.clone())
            } else {
                v.clone()
            };
            Some((prop, shape, v))
        })
        .collect()
}

fn xmp_description(about: &str, m: &Metadata) -> String {
    let mut s = format!(
        "<rdf:Description rdf:about=\"{}\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n",
        xml_escape(about)
    );
    for (prop, shape, v) in xmp_value(m) {
        let v = xml_escape(&v);
        match shape {
            Shape::Alt => s.push_str(&format!(
                "<{prop}><rdf:Alt><rdf:li xml:lang=\"x-default\">{v}</rdf:li></rdf:Alt></{prop}>\n"
            )),
            Shape::Seq => s.push_str(&format!(
                "<{prop}><rdf:Seq><rdf:li>{v}</rdf:li></rdf:Seq></{prop}>\n"
            )),
            Shape::Simple => s.push_str(&format!("<{prop}>{v}</{prop}>\n")),
        }
    }
    s.push_str("</rdf:Description>\n");
    s
}

/// Remove `name="…"` from every `rdf:Description` start tag.
fn strip_attr(x: &mut String, name: &str) {
    let mut at: usize = 0;
    while let Some(d) = find_start(x, "rdf:Description", at) {
        let Some(gt) = x
            .get(d..)
            .and_then(|t| t.find('>'))
            .map(|g| d.saturating_add(g))
        else {
            return;
        };
        let tag = x.get(d..gt).unwrap_or("").to_string();
        if let Some(v) = attr(&tag, name) {
            // Locate `name` … closing quote in the tag and cut it with the
            // whitespace before it.
            let vstart = (v.as_ptr() as usize).saturating_sub(tag.as_ptr() as usize);
            let vend = vstart.saturating_add(v.len()).saturating_add(1);
            let nstart = tag
                .get(..vstart)
                .and_then(|t| t.rfind(name))
                .unwrap_or(vstart);
            let wstart = tag
                .get(..nstart)
                .map(|t| t.trim_end().len())
                .unwrap_or(nstart);
            x.replace_range(d.saturating_add(wstart)..d.saturating_add(vend), "");
            continue;
        }
        at = gt;
    }
}

/// Rewrite the managed properties in an existing packet. None when it has
/// no `</rdf:RDF>` to insert before.
fn xmp_rewrite(x: &str, m: &Metadata) -> Option<String> {
    let mut x = x.to_string();
    for (_, prop, _, _) in FIELDS {
        while let Some(s) = find_start(&x, prop, 0) {
            let (_, _, e) = element_span(&x, prop, s)?;
            x.replace_range(s..e, "");
        }
        strip_attr(&mut x, prop);
    }
    // xmp:MetadataDate would now be stale; drop it rather than invent one.
    while let Some(s) = find_start(&x, "xmp:MetadataDate", 0) {
        let (_, _, e) = element_span(&x, "xmp:MetadataDate", s)?;
        x.replace_range(s..e, "");
    }
    strip_attr(&mut x, "xmp:MetadataDate");
    let end = x.find("</rdf:RDF>")?;
    if xmp_value(m).is_empty() {
        return Some(x);
    }
    let about = find_start(&x, "rdf:Description", 0)
        .and_then(|d| {
            let gt = d.saturating_add(x.get(d..)?.find('>')?);
            attr(x.get(d..gt)?, "rdf:about").map(xml_unescape)
        })
        .unwrap_or_default();
    x.insert_str(end, &xmp_description(&about, m));
    Some(x)
}

/// A new packet holding only the managed properties.
fn xmp_fresh(m: &Metadata) -> String {
    let mut s = String::from(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    );
    s.push_str(&xmp_description("", m));
    s.push_str("</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>");
    s
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        assert_eq!(
            pdf_date_to_iso("D:20240501102030+02'00'").as_deref(),
            Some("2024-05-01T10:20:30+02:00")
        );
        assert_eq!(pdf_date_to_iso("D:2024").as_deref(), Some("2024"));
        assert_eq!(
            pdf_date_to_iso("D:20240501102030Z00'00'").as_deref(),
            Some("2024-05-01T10:20:30Z")
        );
        assert_eq!(pdf_date_to_iso("garbage"), None);
        assert_eq!(
            iso_to_pdf_date("2024-05-01T10:20:30+02:00").as_deref(),
            Some("D:20240501102030+02'00'")
        );
        assert_eq!(
            iso_to_pdf_date("2024-05-01T10:20:30.123Z").as_deref(),
            Some("D:20240501102030Z")
        );
        assert_eq!(iso_to_pdf_date("2024-05").as_deref(), Some("D:202405"));
        assert_eq!(iso_to_pdf_date("2024-13-01"), None);
        assert_eq!(iso_to_pdf_date("yesterday"), None);
        assert_eq!(iso_to_pdf_date("2024-05-01T10:20:30+02:00junk"), None);
    }

    #[test]
    fn utf16le_text() {
        assert_eq!(decode_text(&[0xFF, 0xFE, b'B', 0, b'y', 0]), "By");
    }

    #[test]
    fn xmp_read_forms() {
        let x = r#"<x:xmpmeta><rdf:RDF><rdf:Description rdf:about="" pdf:Producer="P &amp; Q">
<dc:title><rdf:Alt><rdf:li xml:lang="de">Hallo</rdf:li><rdf:li xml:lang="x-default">Hi</rdf:li></rdf:Alt></dc:title>
<xmp:CreatorTool>Tool</xmp:CreatorTool></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(xmp_get(x, "dc:title", Shape::Alt).as_deref(), Some("Hi"));
        assert_eq!(
            xmp_get(x, "pdf:Producer", Shape::Simple).as_deref(),
            Some("P & Q")
        );
        assert_eq!(
            xmp_get(x, "xmp:CreatorTool", Shape::Simple).as_deref(),
            Some("Tool")
        );
        assert_eq!(xmp_get(x, "dc:creator", Shape::Seq), None);
    }

    #[test]
    fn xmp_rewrite_keeps_other_properties() {
        let x = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta><rdf:RDF>
<rdf:Description rdf:about="uuid:1" pdf:Producer="Old" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"><pdfaid:part>2</pdfaid:part>
<dc:title><rdf:Alt><rdf:li xml:lang="x-default">Old</rdf:li></rdf:Alt></dc:title><xmp:MetadataDate>2020</xmp:MetadataDate></rdf:Description>
</rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#;
        let m = Metadata {
            title: Some("New <1>".into()),
            ..Metadata::default()
        };
        let out = xmp_rewrite(x, &m).unwrap();
        assert!(out.contains("<pdfaid:part>2</pdfaid:part>"));
        assert!(!out.contains("Old"));
        assert!(!out.contains("MetadataDate"));
        assert!(out.contains("rdf:about=\"uuid:1\" xmlns:dc"));
        assert_eq!(
            xmp_get(&out, "dc:title", Shape::Alt).as_deref(),
            Some("New <1>")
        );
        assert_eq!(xmp_get(&out, "pdf:Producer", Shape::Simple), None);
        assert!(out.ends_with("<?xpacket end=\"w\"?>"));
    }

    fn classic() -> Document {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/generated/classic.pdf");
        Document::open(std::fs::read(p).unwrap_or_default(), Default::default())
            .unwrap_or_else(|_| Document::empty(Default::default()))
    }

    fn reopen(doc: &Document, incremental: bool) -> Document {
        let opts = crate::writer::SaveOptions {
            incremental,
            ..Default::default()
        };
        let bytes = doc.save(&opts).unwrap_or_default();
        Document::open(bytes, Default::default())
            .unwrap_or_else(|_| Document::empty(Default::default()))
    }

    #[test]
    fn document_round_trip() {
        let mut doc = classic();
        let m = Metadata {
            title: Some("Café — 日本".into()),
            author: Some("A".into()),
            creation_date: Some("2024-05-01T10:20:30+02:00".into()),
            ..Metadata::default()
        };
        doc.set_metadata(&m).unwrap();
        assert_eq!(reopen(&doc, false).metadata().unwrap(), m);
        assert_eq!(reopen(&doc, true).metadata().unwrap(), m);
        let bad = Metadata {
            mod_date: Some("soon".into()),
            ..Metadata::default()
        };
        assert!(doc.set_metadata(&bad).is_err());
    }

    #[test]
    fn xmp_kept_in_sync() {
        let mut doc = classic();
        let packet = xmp_fresh(&Metadata {
            title: Some("Only in XMP".into()),
            producer: Some("X".into()),
            ..Metadata::default()
        });
        let id = doc
            .add(Object::Stream(Box::new(Stream {
                dict: Dict::new(),
                data: StreamData::Owned {
                    bytes: packet.into_bytes(),
                    encoded: false,
                },
            })))
            .unwrap();
        let root = doc.xref().root().unwrap();
        let mut cat = doc.catalog().unwrap().clone();
        cat.insert(Name::from("Metadata"), Object::Ref(id));
        doc.set(root, Object::Dict(cat));
        assert_eq!(
            doc.metadata().unwrap().title.as_deref(),
            Some("Only in XMP")
        );

        let mut m = doc.metadata().unwrap();
        m.title = Some("Both".into());
        m.producer = None;
        doc.set_metadata(&m).unwrap();
        let back = reopen(&doc, false);
        let xmp = back.xmp_text().unwrap();
        assert_eq!(
            xmp_get(&xmp, "dc:title", Shape::Alt).as_deref(),
            Some("Both")
        );
        assert_eq!(xmp_get(&xmp, "pdf:Producer", Shape::Simple), None);
        assert_eq!(back.metadata().unwrap(), m);
    }
}
