//! Full-rewrite save (D15).
//!
//! Objects reachable from the trailer `/Root` and `/Info` are written,
//! renumbered densely from 1 in breadth-first order, generation 0. Stream
//! bytes are copied raw; streams held decoded in memory are Flate-compressed.
//! Output is deterministic: identical input and options give identical bytes.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::idhash;
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};
use crate::xref::XrefEntry;

/// Options for [`Document::save`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveOptions {
    /// Write an xref stream with object streams (PDF 1.5+). When false, a
    /// classic xref table is written and no object streams are used.
    pub xref_stream: bool,
    /// Objects per object stream.
    pub objects_per_stream: usize,
    /// Lossless compression (D22): recompress Flate streams at the highest
    /// level, Flate-encode unfiltered streams, and merge duplicate objects.
    /// Slower; output is only ever smaller per stream.
    pub compress: bool,
    /// Lossy image recompression (D23): downsample images drawn above
    /// `max_dpi` and re-encode them as JPEG. `None` (the default) never
    /// changes image data.
    pub images: Option<crate::images::ImageOptions>,
    /// Incremental update (D29): keep the original bytes and append only
    /// changed and new objects with a new cross-reference section. Ignores
    /// `xref_stream` (the section matches the file's last one) and cannot
    /// be combined with `compress` or `images`.
    pub incremental: bool,
}

impl Default for SaveOptions {
    fn default() -> Self {
        SaveOptions {
            xref_stream: true,
            objects_per_stream: 100,
            compress: false,
            images: None,
            incremental: false,
        }
    }
}

/// An object ready to write. References keep their input numbers and are
/// renumbered while serializing, so objects need not be cloned.
pub(crate) enum Prepared<'a> {
    Plain(Cow<'a, Object>),
    Stream { dict: Dict, data: Cow<'a, [u8]> },
}

/// Input object id → output number. Ids missing from it are written `null`.
pub(crate) type Renum = BTreeMap<ObjId, u32>;

impl Document {
    /// Serialize the document (D15 full rewrite).
    pub fn save(&self, opts: &SaveOptions) -> Result<Vec<u8>> {
        if opts.incremental {
            if opts.compress || opts.images.is_some() {
                return Err(Error::new(
                    ErrorKind::InvalidArgument,
                    "an incremental save cannot compress or recompress images",
                ));
            }
            return self.save_incremental();
        }
        // Pages recovered by scanning, and blank stand-ins for missing page
        // objects, are not reachable through the catalog's `/Pages`; writing
        // from `/Root` would drop them. Merge builds a fresh page tree from
        // the page list.
        if let Ok(tree) = self.page_tree()
            && (tree.recovered || tree.placeholders > 0)
            && !tree.pages.is_empty()
        {
            let input = crate::merge::MergeInput {
                doc: self,
                pages: None,
            };
            return crate::merge::merge(&[input])?.save(opts);
        }
        let root = self
            .xref()
            .root()
            .ok_or_else(|| Error::new(ErrorKind::Xref, "trailer has no /Root"))?;
        let info = self.trailer().get(b"Info").and_then(Object::as_ref_id);

        // 1. Number reachable objects breadth-first.
        let mut renum: BTreeMap<ObjId, u32> = BTreeMap::new();
        let mut order: Vec<ObjId> = Vec::new();
        let mut queue: VecDeque<ObjId> = VecDeque::new();
        for start in std::iter::once(root).chain(info) {
            self.enqueue(start, &mut renum, &mut order, &mut queue)?;
        }
        let placements = match &opts.images {
            Some(_) => crate::images::placements(self),
            None => Default::default(),
        };
        let mut prepared: Vec<Prepared> = Vec::new();
        while let Some(id) = queue.pop_front() {
            let obj = self.get(id)?;
            let mut refs = Vec::new();
            let p = match obj {
                Object::Stream(s) => {
                    let lossy = match (&opts.images, placements.get(&id)) {
                        (Some(io), Some(place)) => self
                            .raw(s)
                            .ok()
                            .and_then(|raw| crate::images::recompress(self, s, raw, *place, io)),
                        _ => None,
                    };
                    let (dict, data) = match lossy {
                        Some((mut dict, jpeg)) => {
                            dict.insert(Name::from("Length"), int(jpeg.len()));
                            (dict, Cow::Owned(jpeg))
                        }
                        None => self.prepare_stream(s, opts.compress)?,
                    };
                    collect_refs_dict(&dict, &mut refs);
                    Prepared::Stream { dict, data }
                }
                Object::Dict(d) if id == root && d.get(b"Version").is_some() => {
                    let mut d = d.clone();
                    d.remove(b"Version");
                    collect_refs_dict(&d, &mut refs);
                    Prepared::Plain(Cow::Owned(Object::Dict(d)))
                }
                other => {
                    collect_refs(other, &mut refs);
                    Prepared::Plain(Cow::Borrowed(other))
                }
            };
            for r in refs {
                self.enqueue(r, &mut renum, &mut order, &mut queue)?;
            }
            prepared.push(p);
        }
        let mut new_root = renum.get(&root).copied().unwrap_or(1);
        let mut new_info = info.and_then(|i| renum.get(&i).copied());
        // Dedup compares objects by their output form, so compress
        // renumbers up front; a plain save renumbers while writing.
        let map = if opts.compress {
            for p in &mut prepared {
                match p {
                    Prepared::Plain(o) => remap(o.to_mut(), &renum),
                    Prepared::Stream { dict, .. } => remap_dict(dict, &renum),
                }
            }
            (new_root, new_info) = crate::compress::dedup(&mut prepared, new_root, new_info);
            None
        } else {
            Some(&renum)
        };
        let version = self.output_version(opts.xref_stream);

        let mut w = Writer::new(version);
        let data_len: usize = prepared
            .iter()
            .map(|p| match p {
                Prepared::Stream { data, .. } => data.len().saturating_add(128),
                Prepared::Plain(_) => 64,
            })
            .fold(0, usize::saturating_add);
        w.out.reserve(data_len);
        let count = u32::try_from(prepared.len())
            .map_err(|_| Error::new(ErrorKind::Internal, "too many objects"))?;
        if opts.xref_stream {
            w.write_compressed(
                prepared,
                count,
                opts.objects_per_stream.max(1),
                map,
                opts.compress,
            );
        } else {
            for (i, p) in prepared.iter().enumerate() {
                let num = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
                w.write_indirect(num, p, map);
            }
        }
        let first_id = self.first_id();
        w.finish(new_root, new_info, first_id, opts.xref_stream);
        Ok(w.out)
    }

    /// Original bytes plus changed and new objects (D29).
    fn save_incremental(&self) -> Result<Vec<u8>> {
        let unsupported = |m: &str| Err(Error::new(ErrorKind::Unsupported, m.to_owned()));
        let data = self.data();
        if data.is_empty() {
            return unsupported("incremental save needs a document opened from bytes");
        }
        if self.was_encrypted() {
            return unsupported("incremental save of an encrypted document is not supported");
        }
        if self.xref().reconstructed {
            return unsupported(
                "incremental save of a document whose cross-reference table was rebuilt is not supported",
            );
        }
        if let Ok(tree) = self.page_tree()
            && (tree.recovered || tree.placeholders > 0)
        {
            return unsupported(
                "incremental save of a document with recovered pages is not supported",
            );
        }
        let mut out = data.to_vec();
        if self.overlay().is_empty() {
            return Ok(out);
        }
        let prev = last_startxref(data)
            .ok_or_else(|| Error::new(ErrorKind::Xref, "no startxref to chain from"))?;
        let stream_xref = !data
            .get(prev..)
            .is_some_and(|d| d.trim_ascii_start().starts_with(b"xref"));
        if !out.ends_with(b"\n") && !out.ends_with(b"\r") {
            out.push(b'\n');
        }
        let pos = |out: &Vec<u8>| u64::try_from(out.len()).unwrap_or(u64::MAX);
        // num → (offset, generation)
        let mut written: BTreeMap<u32, (u64, u16)> = BTreeMap::new();
        for (num, obj) in self.overlay() {
            let generation = match self.xref().get(*num) {
                Some(XrefEntry::InUse { generation, .. }) => generation,
                _ => 0,
            };
            written.insert(*num, (pos(&out), generation));
            out.extend_from_slice(format!("{num} {generation} obj\n").as_bytes());
            match obj {
                Object::Stream(st) => {
                    let (dict, bytes) = self.prepare_stream(st, false)?;
                    write_dict(&mut out, &dict);
                    out.extend_from_slice(b"\nstream\n");
                    out.extend_from_slice(&bytes);
                    out.extend_from_slice(b"\nendstream");
                }
                other => write_object(&mut out, other),
            }
            out.extend_from_slice(b"\nendobj\n");
        }
        let old_size = match self.trailer().get(b"Size") {
            Some(Object::Integer(n)) => u32::try_from(*n).unwrap_or(0),
            _ => 0,
        };
        let mut trailer = Dict::new();
        for key in [&b"Root"[..], b"Info"] {
            if let Some(v) = self.trailer().get(key) {
                trailer.insert(Name::new(key.to_vec()), v.clone());
            }
        }
        let first = self
            .first_id()
            .unwrap_or_else(|| idhash::digest(data).to_vec());
        let second = idhash::digest(&out).to_vec();
        trailer.insert(
            Name::from("ID"),
            Object::Array(vec![
                Object::String(PdfString {
                    bytes: first,
                    hex: true,
                }),
                Object::String(PdfString {
                    bytes: second,
                    hex: true,
                }),
            ]),
        );
        trailer.insert(Name::from("Prev"), int(prev));
        // Contiguous runs of object numbers.
        let runs = |nums: Vec<u32>| -> Vec<(u32, u32)> {
            let mut runs: Vec<(u32, u32)> = Vec::new();
            for n in nums {
                match runs.last_mut() {
                    Some((start, len)) if start.saturating_add(*len) == n => {
                        *len = len.saturating_add(1)
                    }
                    _ => runs.push((n, 1)),
                }
            }
            runs
        };
        let xref_at = pos(&out);
        if stream_xref {
            let me = self.next_object_number().max(old_size);
            let size = me.saturating_add(1);
            written.insert(me, (xref_at, 0));
            let mut rows = Vec::new();
            for (off, generation) in written.values() {
                rows.push(1u8);
                rows.extend_from_slice(&u32::try_from(*off).unwrap_or(u32::MAX).to_be_bytes());
                rows.extend_from_slice(&generation.to_be_bytes());
            }
            let index: Vec<Object> = runs(written.keys().copied().collect())
                .into_iter()
                .flat_map(|(s, l)| [Object::Integer(i64::from(s)), Object::Integer(i64::from(l))])
                .collect();
            let body = crate::flate::deflate_zlib(&rows);
            trailer.insert(Name::from("Type"), Object::Name(Name::from("XRef")));
            trailer.insert(Name::from("Size"), Object::Integer(i64::from(size)));
            trailer.insert(Name::from("W"), Object::Array(vec![int(1), int(4), int(2)]));
            trailer.insert(Name::from("Index"), Object::Array(index));
            trailer.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            trailer.insert(Name::from("Length"), int(body.len()));
            out.extend_from_slice(format!("{me} 0 obj\n").as_bytes());
            write_dict(&mut out, &trailer);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(&body);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            let size = self.next_object_number().max(old_size);
            out.extend_from_slice(b"xref\n");
            for (start, len) in runs(written.keys().copied().collect()) {
                out.extend_from_slice(format!("{start} {len}\n").as_bytes());
                for n in start..start.saturating_add(len) {
                    let (off, generation) = written.get(&n).copied().unwrap_or((0, 0));
                    out.extend_from_slice(format!("{off:010} {generation:05} n \n").as_bytes());
                }
            }
            trailer.insert(Name::from("Size"), Object::Integer(i64::from(size)));
            out.extend_from_slice(b"trailer\n");
            write_dict(&mut out, &trailer);
            out.push(b'\n');
        }
        out.extend_from_slice(format!("startxref\n{xref_at}\n%%EOF\n").as_bytes());
        Ok(out)
    }

    fn enqueue(
        &self,
        id: ObjId,
        renum: &mut Renum,
        order: &mut Vec<ObjId>,
        queue: &mut VecDeque<ObjId>,
    ) -> Result<()> {
        if renum.contains_key(&id) {
            return Ok(());
        }
        // References to null (missing, free, unreadable) are written as
        // `null` rather than getting a number.
        if matches!(self.get(id)?, Object::Null) {
            return Ok(());
        }
        let num = u32::try_from(order.len())
            .map_err(|_| Error::new(ErrorKind::Internal, "too many objects"))?
            .saturating_add(1);
        renum.insert(id, num);
        order.push(id);
        queue.push_back(id);
        Ok(())
    }

    /// Stream dictionary with a direct `/Length` and the bytes to write.
    fn prepare_stream<'a>(
        &'a self,
        s: &'a Stream,
        compress: bool,
    ) -> Result<(Dict, Cow<'a, [u8]>)> {
        let mut dict = s.dict.clone();
        let data = match &s.data {
            StreamData::Owned {
                bytes,
                encoded: false,
            } => {
                dict.remove(b"DecodeParms");
                dict.remove(b"DP");
                dict.remove(b"F");
                dict.insert(
                    Name::from("Filter"),
                    Object::Name(Name::from("FlateDecode")),
                );
                Cow::Owned(if compress {
                    crate::flate::deflate_zlib_best(bytes)
                } else {
                    crate::flate::deflate_zlib(bytes)
                })
            }
            _ if compress => {
                let cap = usize::try_from(self.limits().max_stream_decoded).unwrap_or(usize::MAX);
                crate::compress::recompress(&mut dict, Cow::Borrowed(self.raw(s)?), cap)
            }
            _ => Cow::Borrowed(self.raw(s)?),
        };
        dict.insert(
            Name::from("Length"),
            Object::Integer(i64::try_from(data.len()).unwrap_or(i64::MAX)),
        );
        Ok((dict, data))
    }

    /// Highest input version (header or catalog `/Version`), at least 1.5
    /// when object streams are written.
    fn output_version(&self, xref_stream: bool) -> (u8, u8) {
        let mut v = header_version(self.data(), self.xref().header_offset).unwrap_or((1, 4));
        if let Ok(cat) = self.catalog()
            && let Some(name) = cat.get(b"Version").and_then(Object::as_name)
            && let Some(cv) = parse_version(name)
        {
            v = v.max(cv);
        }
        if xref_stream {
            v = v.max((1, 5));
        }
        v
    }

    fn first_id(&self) -> Option<Vec<u8>> {
        match self.trailer().get(b"ID") {
            Some(Object::Array(a)) => match a.first() {
                Some(Object::String(s)) if !s.bytes.is_empty() => Some(s.bytes.clone()),
                _ => None,
            },
            _ => None,
        }
    }
}

/// Offset after the last `startxref` keyword (anywhere in the file, as the
/// reader looks for it).
fn last_startxref(data: &[u8]) -> Option<usize> {
    let at = data.windows(9).rposition(|w| w == b"startxref")?;
    let rest = data.get(at.saturating_add(9)..)?.trim_ascii_start();
    let digits: Vec<u8> = rest
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .copied()
        .collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

fn header_version(data: &[u8], at: usize) -> Option<(u8, u8)> {
    let rest = data.get(at..)?.strip_prefix(b"%PDF-")?;
    parse_version(rest.get(..3)?)
}

fn parse_version(s: &[u8]) -> Option<(u8, u8)> {
    match s {
        [maj @ b'1'..=b'9', b'.', min @ b'0'..=b'9', ..] => {
            Some((maj.saturating_sub(b'0'), min.saturating_sub(b'0')))
        }
        _ => None,
    }
}

fn collect_refs(o: &Object, out: &mut Vec<ObjId>) {
    match o {
        Object::Ref(id) => out.push(*id),
        Object::Array(a) => a.iter().for_each(|x| collect_refs(x, out)),
        Object::Dict(d) => collect_refs_dict(d, out),
        Object::Stream(s) => collect_refs_dict(&s.dict, out),
        _ => {}
    }
}

fn collect_refs_dict(d: &Dict, out: &mut Vec<ObjId>) {
    d.iter().for_each(|(_, v)| collect_refs(v, out));
}

fn remap(o: &mut Object, renum: &Renum) {
    match o {
        Object::Ref(id) => {
            *o = match renum.get(id) {
                Some(n) => Object::Ref(ObjId::new(*n, 0)),
                None => Object::Null,
            }
        }
        Object::Array(a) => a.iter_mut().for_each(|x| remap(x, renum)),
        Object::Dict(d) => remap_dict(d, renum),
        Object::Stream(s) => remap_dict(&mut s.dict, renum),
        _ => {}
    }
}

fn remap_dict(d: &mut Dict, renum: &Renum) {
    d.iter_mut().for_each(|(_, v)| remap(v, renum));
}

// ---- serialization ---------------------------------------------------------

/// Append the PDF syntax for `o`.
pub fn write_object(out: &mut Vec<u8>, o: &Object) {
    write_obj(out, o, None);
}

fn write_int(out: &mut Vec<u8>, i: i64) {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    let mut v = i.unsigned_abs();
    loop {
        pos = pos.saturating_sub(1);
        if let Some(d) = buf.get_mut(pos) {
            *d = b'0'.wrapping_add((v % 10) as u8);
        }
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if i < 0 {
        out.push(b'-');
    }
    out.extend_from_slice(buf.get(pos..).unwrap_or_default());
}

/// Serialize `o`, renumbering references through `map` when given.
fn write_obj(out: &mut Vec<u8>, o: &Object, map: Option<&Renum>) {
    match o {
        Object::Null => out.extend_from_slice(b"null"),
        Object::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Object::Integer(i) => write_int(out, *i),
        Object::Real(r) => write_real(out, *r),
        Object::Name(n) => write_name(out, n),
        Object::String(s) => write_string(out, s),
        Object::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                write_obj(out, x, map);
            }
            out.push(b']');
        }
        Object::Dict(d) => write_dict_m(out, d, map),
        // A stream can only be written as an indirect object; inside another
        // object, keep its dictionary (never produced by the parser).
        Object::Stream(s) => write_dict_m(out, &s.dict, map),
        Object::Ref(id) => {
            let (num, generation) = match map {
                None => (id.num, id.generation),
                Some(m) => match m.get(id) {
                    Some(&n) => (n, 0),
                    None => {
                        out.extend_from_slice(b"null");
                        return;
                    }
                },
            };
            write_int(out, i64::from(num));
            out.push(b' ');
            write_int(out, i64::from(generation));
            out.extend_from_slice(b" R");
        }
    }
}

fn write_dict(out: &mut Vec<u8>, d: &Dict) {
    write_dict_m(out, d, None);
}

fn write_dict_m(out: &mut Vec<u8>, d: &Dict, map: Option<&Renum>) {
    out.extend_from_slice(b"<<");
    for (k, v) in d.iter() {
        write_name(out, k);
        out.push(b' ');
        write_obj(out, v, map);
    }
    out.extend_from_slice(b">>");
}

/// Reals in plain decimal notation (PDF has no exponent form).
fn write_real(out: &mut Vec<u8>, r: f64) {
    if !r.is_finite() {
        out.push(b'0');
        return;
    }
    // Rust's `Display` for f64 never uses exponent notation and prints the
    // shortest representation that round-trips.
    let s = r.to_string();
    // Drop a trailing ".0" only while the value fits an integer comfortably;
    // a huge whole number written without a point would read back as an
    // out-of-range integer.
    let s = s.strip_suffix(".0").unwrap_or(&s);
    out.extend_from_slice(s.as_bytes());
    if r.abs() >= 1e15 && !s.contains('.') {
        out.extend_from_slice(b".0");
    }
}

fn write_name(out: &mut Vec<u8>, n: &Name) {
    out.push(b'/');
    for &b in n.as_bytes() {
        let plain = (0x21..=0x7e).contains(&b)
            && !matches!(
                b,
                b'#' | b'/' | b'%' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}'
            );
        if plain {
            out.push(b);
        } else {
            out.extend_from_slice(&[b'#', hex_digit(b >> 4), hex_digit(b & 15)]);
        }
    }
}

fn hex_digit(n: u8) -> u8 {
    b"0123456789ABCDEF"
        .get(usize::from(n))
        .copied()
        .unwrap_or(b'0')
}

fn write_string(out: &mut Vec<u8>, s: &PdfString) {
    if s.hex {
        out.push(b'<');
        for &b in &s.bytes {
            out.extend_from_slice(&[hex_digit(b >> 4), hex_digit(b & 15)]);
        }
        out.push(b'>');
        return;
    }
    out.push(b'(');
    for &b in &s.bytes {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'(' => out.extend_from_slice(b"\\("),
            b')' => out.extend_from_slice(b"\\)"),
            // A raw CR would be read back as LF.
            b'\r' => out.extend_from_slice(b"\\r"),
            _ => out.push(b),
        }
    }
    out.push(b')');
}

struct Writer {
    out: Vec<u8>,
    /// Object number → xref entry (type, field2, field3).
    entries: BTreeMap<u32, (u8, u64, u64)>,
}

impl Writer {
    fn new((maj, min): (u8, u8)) -> Self {
        let mut out = format!("%PDF-{maj}.{min}\n").into_bytes();
        out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");
        Writer {
            out,
            entries: BTreeMap::new(),
        }
    }

    fn offset(&self) -> u64 {
        u64::try_from(self.out.len()).unwrap_or(u64::MAX)
    }

    fn write_indirect(&mut self, num: u32, p: &Prepared, map: Option<&Renum>) {
        self.entries.insert(num, (1, self.offset(), 0));
        write_int(&mut self.out, i64::from(num));
        self.out.extend_from_slice(b" 0 obj\n");
        match p {
            Prepared::Plain(o) => write_obj(&mut self.out, o, map),
            Prepared::Stream { dict, data } => self.stream_body(dict, data, map),
        }
        self.out.extend_from_slice(b"\nendobj\n");
    }

    fn stream_body(&mut self, dict: &Dict, data: &[u8], map: Option<&Renum>) {
        write_dict_m(&mut self.out, dict, map);
        self.out.extend_from_slice(b"\nstream\n");
        self.out.extend_from_slice(data);
        self.out.extend_from_slice(b"\nendstream");
    }

    /// Streams written directly; every other object packed into object
    /// streams numbered after the content objects.
    fn write_compressed(
        &mut self,
        prepared: Vec<Prepared>,
        count: u32,
        per: usize,
        map: Option<&Renum>,
        best: bool,
    ) {
        let mut pending: Vec<(u32, Cow<'_, Object>)> = Vec::new();
        for (i, p) in prepared.into_iter().enumerate() {
            let num = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
            match p {
                Prepared::Plain(o) => pending.push((num, o)),
                s @ Prepared::Stream { .. } => self.write_indirect(num, &s, map),
            }
        }
        let mut next = count.saturating_add(1);
        for chunk in pending.chunks(per) {
            let stm = next;
            next = next.saturating_add(1);
            let mut header = Vec::new();
            let mut body = Vec::new();
            for (index, (num, o)) in chunk.iter().enumerate() {
                write_int(&mut header, i64::from(*num));
                header.push(b' ');
                write_int(&mut header, i64::try_from(body.len()).unwrap_or(i64::MAX));
                header.push(b' ');
                write_obj(&mut body, o, map);
                body.push(b'\n');
                self.entries.insert(*num, (2, u64::from(stm), index as u64));
            }
            let first = header.len();
            header.extend_from_slice(&body);
            let data = if best {
                crate::flate::deflate_zlib_best(&header)
            } else {
                crate::flate::deflate_zlib(&header)
            };
            let mut dict = Dict::new();
            dict.insert(Name::from("Type"), Object::Name(Name::from("ObjStm")));
            dict.insert(Name::from("N"), int(chunk.len()));
            dict.insert(Name::from("First"), int(first));
            dict.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            dict.insert(Name::from("Length"), int(data.len()));
            self.write_indirect(
                stm,
                &Prepared::Stream {
                    dict,
                    data: Cow::Owned(data),
                },
                None,
            );
        }
    }

    fn id_array(&self, first: Option<Vec<u8>>) -> Object {
        let hash = idhash::digest(&self.out).to_vec();
        let first = first.unwrap_or_else(|| hash.clone());
        Object::Array(vec![
            Object::String(PdfString {
                bytes: first,
                hex: true,
            }),
            Object::String(PdfString {
                bytes: hash,
                hex: true,
            }),
        ])
    }

    fn finish(&mut self, root: u32, info: Option<u32>, first_id: Option<Vec<u8>>, stream: bool) {
        let id = self.id_array(first_id);
        let mut trailer = Dict::new();
        if stream {
            let xref_num = self
                .entries
                .keys()
                .next_back()
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            let size = xref_num.saturating_add(1);
            let xref_off = self.offset();
            self.entries.insert(xref_num, (1, xref_off, 0));
            let mut rows = Vec::new();
            for num in 0..size {
                let (t, f2, f3) = if num == 0 {
                    (0, 0, 65535)
                } else {
                    self.entries.get(&num).copied().unwrap_or((0, 0, 0))
                };
                rows.push(t);
                rows.extend_from_slice(&f2.to_be_bytes()[4..]);
                rows.extend_from_slice(&f3.to_be_bytes()[6..]);
            }
            let data = crate::flate::deflate_zlib(&rows);
            trailer.insert(Name::from("Type"), Object::Name(Name::from("XRef")));
            trailer.insert(Name::from("Size"), Object::Integer(i64::from(size)));
            trailer.insert(Name::from("W"), Object::Array(vec![int(1), int(4), int(2)]));
            self.trailer_keys(&mut trailer, root, info, id);
            trailer.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            trailer.insert(Name::from("Length"), int(data.len()));
            self.out
                .extend_from_slice(format!("{xref_num} 0 obj\n").as_bytes());
            self.stream_body(&trailer, &data, None);
            self.out.extend_from_slice(b"\nendobj\n");
            self.out
                .extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());
        } else {
            let size = self
                .entries
                .keys()
                .next_back()
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            let xref_off = self.offset();
            let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
            for num in 1..size {
                match self.entries.get(&num) {
                    Some((1, off, _)) => table.push_str(&format!("{off:010} 00000 n \n")),
                    _ => table.push_str("0000000000 00000 f \n"),
                }
            }
            self.out.extend_from_slice(table.as_bytes());
            trailer.insert(Name::from("Size"), Object::Integer(i64::from(size)));
            self.trailer_keys(&mut trailer, root, info, id);
            self.out.extend_from_slice(b"trailer\n");
            write_dict(&mut self.out, &trailer);
            self.out
                .extend_from_slice(format!("\nstartxref\n{xref_off}\n%%EOF\n").as_bytes());
        }
    }

    fn trailer_keys(&self, t: &mut Dict, root: u32, info: Option<u32>, id: Object) {
        t.insert(Name::from("Root"), Object::Ref(ObjId::new(root, 0)));
        if let Some(i) = info {
            t.insert(Name::from("Info"), Object::Ref(ObjId::new(i, 0)));
        }
        t.insert(Name::from("ID"), id);
    }
}

fn int(n: usize) -> Object {
    Object::Integer(i64::try_from(n).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(o: &Object) -> String {
        let mut v = Vec::new();
        write_object(&mut v, o);
        String::from_utf8_lossy(&v).into_owned()
    }

    #[test]
    fn serializes_atoms() {
        assert_eq!(s(&Object::Real(1.5)), "1.5");
        assert_eq!(s(&Object::Real(2.0)), "2");
        assert_eq!(s(&Object::Real(1e-7)), "0.0000001");
        assert_eq!(s(&Object::Real(f64::NAN)), "0");
        assert_eq!(
            s(&Object::Real(1.844_674_407_338_646e19)),
            "18446744073386460000.0"
        );
        assert_eq!(
            s(&Object::Name(Name::new(&b"A B#/\x01"[..]))),
            "/A#20B#23#2F#01"
        );
        assert_eq!(
            s(&Object::String(PdfString {
                bytes: b"a(b)\\\r".to_vec(),
                hex: false
            })),
            "(a\\(b\\)\\\\\\r)"
        );
        assert_eq!(
            s(&Object::String(PdfString {
                bytes: vec![0, 255],
                hex: true
            })),
            "<00FF>"
        );
    }
}
