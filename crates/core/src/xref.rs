//! Cross-reference loading (ISO 32000-1 §7.5.4–7.5.8, Annex C.2).
//!
//! One rule covers plain, incremental, hybrid and linearized files: start at
//! the last `startxref`, walk sections newest-first via `/Prev`, and never let
//! an older section overwrite a newer entry or trailer key. Within a hybrid
//! section, entries from its `/XRefStm` stream fill gaps and free slots left
//! by its classic table. If the chain is broken the table is rebuilt by
//! scanning the file for `N G obj` (lenient mode only: strict fails).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use crate::error::{Diagnostics, Error, ErrorKind, LimitKind, Result, Warning, WarningCode};
use crate::filters;
use crate::lexer::{Lexer, Token, is_regular, is_whitespace};
use crate::limits::Limits;
use crate::object::{Dict, Name, ObjId, Object, StreamData};
use crate::objstm;
use crate::parser::Parser;
use crate::partial;

/// Where an object lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XrefEntry {
    /// Free or deleted: references to it resolve to null.
    Free,
    /// Uncompressed object at a byte offset in the file.
    InUse { offset: usize, generation: u16 },
    /// Object `index` inside object stream `stream` (generation 0).
    Compressed { stream: u32, index: u32 },
}

/// The merged cross-reference table and trailer of a document.
#[derive(Debug, Clone, PartialEq)]
pub struct Xref {
    pub entries: BTreeMap<u32, XrefEntry>,
    /// Merged trailer, newest keys winning.
    pub trailer: Dict,
    /// True when the table was rebuilt by scanning.
    pub reconstructed: bool,
    /// Byte offset of `%PDF-` (0 for conforming files).
    pub header_offset: usize,
    /// A catalog to add as a new object when the file has none we can
    /// reference: a direct `/Root` dictionary, or one built around a
    /// page-tree root found by the rebuild scan.
    pub synthetic_root: Option<Dict>,
    /// First `/Type /Pages` dictionary without `/Parent` seen by the scan.
    pub pages_root: Option<ObjId>,
    /// Object streams the rebuild scan could not read, usually because
    /// they are encrypted; indexed once the document can decrypt them.
    pub pending_objstms: Vec<u32>,
}

impl Xref {
    pub fn get(&self, num: u32) -> Option<XrefEntry> {
        self.entries.get(&num).copied()
    }

    /// The catalog reference from the trailer.
    pub fn root(&self) -> Option<ObjId> {
        self.trailer.get(b"Root").and_then(Object::as_ref_id)
    }
}

/// Load the cross-reference data of `data`.
pub fn load(data: &[u8], limits: &Limits, diag: &mut Diagnostics) -> Result<Xref> {
    if u64::try_from(data.len()).unwrap_or(u64::MAX) > limits.max_file_size {
        return Err(Error::limit(
            LimitKind::FileSize,
            format!(
                "file is {} bytes; limit is {}",
                data.len(),
                limits.max_file_size
            ),
        ));
    }
    let header_offset = find_header(data, diag)?;

    let chain = find_startxref(data, diag).and_then(|start| {
        let mut read = |at, diag: &mut Diagnostics| read_section(data, at, limits, diag);
        load_chain(start, &mut read, limits, diag)
    });
    let mut xref = match chain {
        Ok(x) if x.root().is_some() => x,
        Ok(_) => {
            diag.warn(Warning::new(
                WarningCode::XrefReconstructed,
                0,
                "trailer has no /Root; rebuilding xref",
            ))?;
            reconstruct(data, limits)?
        }
        Err(e) if matches!(e.kind, ErrorKind::Limit(_) | ErrorKind::Encrypted) => return Err(e),
        Err(e) => {
            let at = e.offset.and_then(|o| usize::try_from(o).ok()).unwrap_or(0);
            diag.warn(Warning::new(
                WarningCode::XrefReconstructed,
                at,
                format!(
                    "cross-reference data unusable ({}); rebuilding by scan",
                    e.message()
                ),
            ))?;
            reconstruct(data, limits)?
        }
    };
    xref.header_offset = header_offset;

    if xref.root().is_none() {
        let synth = match xref.trailer.get(b"Root") {
            Some(Object::Dict(d)) if d.get(b"Pages").is_some() => Some(d.clone()),
            _ => xref.pages_root.map(|pages| {
                let mut d = Dict::new();
                d.insert(Name::from("Type"), Object::Name(Name::from("Catalog")));
                d.insert(Name::from("Pages"), Object::Ref(pages));
                d
            }),
        };
        if let Some(d) = synth {
            diag.warn(Warning::new(
                WarningCode::XrefReconstructed,
                0,
                "no referenceable document catalog; synthesized one",
            ))?;
            xref.synthetic_root = Some(d);
            return Ok(xref);
        }
        return Err(Error::new(
            ErrorKind::Xref,
            "no document catalog found, even after rebuilding the xref",
        ));
    }
    Ok(xref)
}

fn find_header(data: &[u8], diag: &mut Diagnostics) -> Result<usize> {
    let window = data.get(..data.len().min(1024 + 5)).unwrap_or_default();
    match window.windows(5).position(|w| w == b"%PDF-") {
        Some(0) => Ok(0),
        Some(at) => {
            diag.warn(Warning::new(
                WarningCode::HeaderOffset,
                at,
                format!("%PDF- header at byte {at}, not 0"),
            ))?;
            Ok(at)
        }
        None => {
            diag.warn(Warning::new(
                WarningCode::MissingHeader,
                0,
                "no %PDF- header in the first 1024 bytes",
            ))?;
            Ok(0)
        }
    }
}

/// Follow the chain of sections from `start`, reading each with `read`.
pub(crate) fn load_chain(
    start: usize,
    read: &mut dyn FnMut(usize, &mut Diagnostics) -> Result<Section>,
    limits: &Limits,
    diag: &mut Diagnostics,
) -> Result<Xref> {
    let mut entries = BTreeMap::new();
    let mut trailer = Dict::new();
    let mut visited = BTreeSet::new();
    let mut next = Some(start);
    let mut sections: u32 = 0;

    while let Some(offset) = next {
        if !visited.insert(offset) {
            diag.warn(Warning::new(
                WarningCode::BrokenXref,
                offset,
                "/Prev chain loops; stopped",
            ))?;
            break;
        }
        sections = sections.saturating_add(1);
        if sections > limits.max_xref_sections {
            return Err(Error::limit(
                LimitKind::XrefSections,
                format!(
                    "more than {} cross-reference sections",
                    limits.max_xref_sections
                ),
            ));
        }
        let (local, dict) = read(offset, diag)?;
        for (num, entry) in local {
            entries.entry(num).or_insert(entry);
        }
        if entries.len() as u64 > limits.max_objects {
            return Err(Error::limit(
                LimitKind::ObjectCount,
                "too many cross-reference entries",
            ));
        }
        next = dict
            .get(b"Prev")
            .and_then(Object::as_integer)
            .and_then(|p| usize::try_from(p).ok());
        for (key, value) in dict.iter() {
            if trailer.get(key.as_bytes()).is_none() {
                trailer.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(Xref {
        entries,
        trailer,
        reconstructed: false,
        header_offset: 0,
        synthetic_root: None,
        pages_root: None,
        pending_objstms: Vec::new(),
    })
}

/// Offset given by the last `startxref` in the file.
pub(crate) fn find_startxref(data: &[u8], diag: &mut Diagnostics) -> Result<usize> {
    let kw = rfind(data, b"startxref")
        .ok_or_else(|| Error::new(ErrorKind::Xref, "no 'startxref' found"))?;
    let mut lex = Lexer::new(data);
    lex.set_pos(kw.saturating_add(b"startxref".len()));
    match lex.next_token(diag)? {
        Token::Integer(n) => usize::try_from(n)
            .ok()
            .filter(|o| *o < data.len())
            .ok_or_else(|| Error::new(ErrorKind::Xref, "startxref offset outside the file").at(kw)),
        _ => Err(Error::new(ErrorKind::Xref, "startxref not followed by an offset").at(kw)),
    }
}

pub(crate) type Section = (BTreeMap<u32, XrefEntry>, Dict);

/// Read one section (classic table + trailer, or xref stream) at `offset`.
pub(crate) fn read_section(
    data: &[u8],
    offset: usize,
    limits: &Limits,
    diag: &mut Diagnostics,
) -> Result<Section> {
    let all = 0..data.len();
    read_section_in(data, std::slice::from_ref(&all), offset, limits, diag)
}

/// [`read_section`] of a file of which only the ranges `have` are present:
/// each part is read no further than the bytes there.
pub(crate) fn read_section_in(
    file: &[u8],
    have: &[Range<usize>],
    offset: usize,
    limits: &Limits,
    diag: &mut Diagnostics,
) -> Result<Section> {
    let cut = |at| file.get(..partial::upto(have, at)).unwrap_or(file);
    let data = cut(offset);
    let mut lex = Lexer::new(data);
    lex.set_pos(offset);
    lex.skip_whitespace();
    if lex.starts_with(b"xref") {
        let pos = lex.pos().saturating_add(4);
        let (mut local, dict) = read_classic(data, file.len(), pos, limits, diag)?;
        if let Some(stm) = dict
            .get(b"XRefStm")
            .and_then(Object::as_integer)
            .and_then(|o| usize::try_from(o).ok())
        {
            match read_xref_stream(cut(stm), file.len(), stm, limits, diag) {
                Ok((hidden, _)) => {
                    // Hybrid file: the stream fills gaps and free slots of this table.
                    for (num, entry) in hidden {
                        let slot = local.entry(num).or_insert(XrefEntry::Free);
                        if *slot == XrefEntry::Free {
                            *slot = entry;
                        }
                    }
                }
                Err(e) if matches!(e.kind, ErrorKind::Limit(_)) => return Err(e),
                Err(e) => diag.warn(Warning::new(
                    WarningCode::BrokenXref,
                    stm,
                    format!("/XRefStm unreadable ({}); ignored", e.message()),
                ))?,
            }
        }
        Ok((local, dict))
    } else {
        read_xref_stream(data, file.len(), lex.pos(), limits, diag)
    }
}

fn read_classic(
    data: &[u8],
    file_len: usize,
    pos: usize,
    limits: &Limits,
    diag: &mut Diagnostics,
) -> Result<Section> {
    let mut local = BTreeMap::new();
    let mut lex = Lexer::new(data);
    lex.set_pos(pos);
    loop {
        let at = lex.pos();
        match lex.next_token(diag)? {
            Token::Keyword(b"trailer") => break,
            Token::Integer(first) => {
                let Token::Integer(count) = lex.next_token(diag)? else {
                    return Err(Error::new(ErrorKind::Xref, "bad xref subsection header").at(at));
                };
                let (Ok(first), Ok(count)) = (u32::try_from(first), u64::try_from(count)) else {
                    return Err(
                        Error::new(ErrorKind::Xref, "negative xref subsection header").at(at),
                    );
                };
                if count > limits.max_objects {
                    return Err(
                        Error::limit(LimitKind::ObjectCount, "xref subsection too large").at(at),
                    );
                }
                for i in 0..count {
                    let entry_at = lex.pos();
                    let (off, generation, kind) = (
                        lex.next_token(diag)?,
                        lex.next_token(diag)?,
                        lex.next_token(diag)?,
                    );
                    let (Token::Integer(off), Token::Integer(generation)) = (off, generation)
                    else {
                        return Err(
                            Error::new(ErrorKind::Xref, "malformed xref entry").at(entry_at)
                        );
                    };
                    let num = u32::try_from(i).ok().and_then(|i| first.checked_add(i));
                    let Some(num) = num else { break };
                    let entry = match kind {
                        Token::Keyword(b"n") => {
                            match (usize::try_from(off), u16::try_from(generation)) {
                                (Ok(offset), Ok(generation)) if offset < file_len => {
                                    XrefEntry::InUse { offset, generation }
                                }
                                _ => {
                                    diag.warn(Warning::new(
                                        WarningCode::BadXrefEntry,
                                        entry_at,
                                        format!("entry for object {num} points outside the file"),
                                    ))?;
                                    XrefEntry::Free
                                }
                            }
                        }
                        Token::Keyword(b"f") => XrefEntry::Free,
                        _ => {
                            return Err(Error::new(
                                ErrorKind::Xref,
                                "xref entry type is not n or f",
                            )
                            .at(entry_at));
                        }
                    };
                    // Object 0 is always free (§7.5.4), whatever the file
                    // claims. Remember a claim otherwise: other readers
                    // (pdf.js) reject the section, so no incremental update
                    // may be built on it (D57).
                    if num == 0 && matches!(entry, XrefEntry::InUse { .. }) {
                        diag.object_zero_in_use = true;
                        diag.warn(Warning::new(
                            WarningCode::BadXrefEntry,
                            entry_at,
                            "xref section marks object 0 in use; read as free",
                        ))?;
                    }
                    // Duplicates within a section: first one wins (D7).
                    local
                        .entry(num)
                        .or_insert(if num == 0 { XrefEntry::Free } else { entry });
                }
            }
            _ => {
                return Err(
                    Error::new(ErrorKind::Xref, "expected xref subsection or 'trailer'").at(at),
                );
            }
        }
    }
    let mut parser = Parser::new(data, limits, diag);
    parser.set_pos(lex.pos());
    match parser.parse_object()? {
        Object::Dict(dict) => Ok((local, dict)),
        _ => Err(Error::new(ErrorKind::Xref, "trailer is not a dictionary").at(lex.pos())),
    }
}

fn read_xref_stream(
    data: &[u8],
    file_len: usize,
    offset: usize,
    limits: &Limits,
    diag: &mut Diagnostics,
) -> Result<Section> {
    let (_, obj) = Parser::new(data, limits, diag).parse_indirect(offset, &mut |_| None)?;
    let Object::Stream(stream) = obj else {
        return Err(Error::new(
            ErrorKind::Xref,
            "xref offset does not point at 'xref' or a stream",
        )
        .at(offset));
    };
    let dict = stream.dict;
    if dict.get(b"Type").and_then(Object::as_name) != Some(b"XRef") {
        return Err(
            Error::new(ErrorKind::Xref, "stream at xref offset is not /Type /XRef").at(offset),
        );
    }
    let StreamData::Raw { offset: start, len } = stream.data else {
        return Err(Error::new(ErrorKind::Internal, "parsed stream not raw"));
    };
    let raw = data
        .get(start..start.saturating_add(len))
        .unwrap_or_default();
    let decoded = filters::decode(raw, &dict, limits.max_stream_decoded, offset, diag)?;

    let w: Vec<usize> = match dict.get(b"W") {
        Some(Object::Array(items)) if items.len() == 3 => items
            .iter()
            .map(|o| {
                o.as_integer()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n <= 8)
            })
            .collect::<Option<_>>()
            .ok_or_else(|| Error::new(ErrorKind::Xref, "invalid /W in xref stream").at(offset))?,
        _ => return Err(Error::new(ErrorKind::Xref, "missing /W in xref stream").at(offset)),
    };
    let (w0, w1, w2) = match w.as_slice() {
        [a, b, c] => (*a, *b, *c),
        _ => return Err(Error::new(ErrorKind::Internal, "W length")),
    };
    let row = w0.saturating_add(w1).saturating_add(w2);
    if row == 0 {
        return Err(Error::new(ErrorKind::Xref, "xref stream /W is all zeros").at(offset));
    }

    let size = dict.get(b"Size").and_then(Object::as_integer).unwrap_or(0);
    let index: Vec<i64> = match dict.get(b"Index") {
        Some(Object::Array(items)) => items.iter().filter_map(Object::as_integer).collect(),
        _ => vec![0, size],
    };

    let mut local = BTreeMap::new();
    let mut rows = decoded.chunks_exact(row);
    'sub: for pair in index.as_chunks::<2>().0 {
        let [first, count] = *pair;
        let (Ok(first), Ok(count)) = (u32::try_from(first), u64::try_from(count)) else {
            break;
        };
        if count > limits.max_objects {
            return Err(
                Error::limit(LimitKind::ObjectCount, "xref stream subsection too large").at(offset),
            );
        }
        for i in 0..count {
            let Some(bytes) = rows.next() else {
                diag.warn(Warning::new(
                    WarningCode::BadXrefEntry,
                    offset,
                    "xref stream data shorter than /Index",
                ))?;
                break 'sub;
            };
            let Some(num) = u32::try_from(i).ok().and_then(|i| first.checked_add(i)) else {
                break 'sub;
            };
            let f0 = be(bytes.get(..w0));
            let f1 = be(bytes.get(w0..w0.saturating_add(w1)));
            let f2 = be(bytes.get(w0.saturating_add(w1)..));
            let kind = if w0 == 0 { 1 } else { f0 };
            let entry = match kind {
                1 => match (usize::try_from(f1), u16::try_from(f2)) {
                    (Ok(offset), Ok(generation)) if offset < file_len => {
                        XrefEntry::InUse { offset, generation }
                    }
                    _ => XrefEntry::Free,
                },
                2 => match (u32::try_from(f1), u32::try_from(f2)) {
                    (Ok(stream), Ok(index)) => XrefEntry::Compressed { stream, index },
                    _ => XrefEntry::Free,
                },
                // Type 0 and unknown types are references to null (E6).
                _ => XrefEntry::Free,
            };
            // Object 0 is always free (§7.5.4), whatever the file claims.
            local
                .entry(num)
                .or_insert(if num == 0 { XrefEntry::Free } else { entry });
        }
    }
    Ok((local, dict))
}

/// Big-endian unsigned integer from up to 8 bytes.
fn be(bytes: Option<&[u8]>) -> u64 {
    bytes
        .unwrap_or_default()
        .iter()
        .fold(0u64, |acc, &b| (acc << 8) | u64::from(b))
}

fn rfind(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).rposition(|w| w == needle)
}

fn find_from(data: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    data.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| from.saturating_add(i))
}

/// Rebuild the xref by scanning for `N G obj` (Annex C.2, checklist section I).
#[inline(never)] // D195: out of line, cold on a first call
pub fn reconstruct(data: &[u8], limits: &Limits) -> Result<Xref> {
    let x = scan(data, limits, true)?;
    let root_found = x.root().is_some_and(|r| x.entries.contains_key(&r.num));
    if root_found || x.pages_root.is_some() {
        return Ok(x);
    }
    // A damaged stream can hide the catalog by swallowing the bytes after
    // it; scan again without skipping stream bodies.
    scan(data, limits, false)
}

/// The rebuild scan. `skip_streams` jumps over stream bodies so object
/// headers inside them are not picked up.
#[inline(never)] // D195: out of line, cold on a first call
fn scan(data: &[u8], limits: &Limits, skip_streams: bool) -> Result<Xref> {
    // Scanning damaged bytes produces noise; recovered problems are summarised
    // by the single `xref-reconstructed` warning the caller already emitted.
    let mut scratch = Diagnostics::new(false, 0);
    let mut entries = BTreeMap::new();
    let mut trailer = Dict::new();
    let mut objstms = Vec::new();
    let mut catalog = None;
    let mut pages_root = None;

    let mut i = 0;
    while let Some(kw) = find_from(data, i, b"obj") {
        i = kw.saturating_add(3);
        let ends_ok = data.get(i).is_none_or(|b| !is_regular(*b));
        let Some(start) = ends_ok.then(|| header_start(data, kw)).flatten() else {
            continue;
        };
        let mut parser = Parser::new(data, limits, &mut scratch);
        let Ok((id, obj)) = parser.parse_indirect(start, &mut |_| None) else {
            continue;
        };
        // Skip past stream bodies so they are not scanned for headers. Other
        // objects are not skipped: a damaged one can make the parser run far
        // past its real end and swallow the objects that follow.
        if skip_streams && matches!(obj, Object::Stream(_)) {
            i = i.max(parser.pos());
        }
        entries.insert(
            id.num,
            XrefEntry::InUse {
                offset: start,
                generation: id.generation,
            },
        );
        if entries.len() as u64 > limits.max_objects {
            return Err(Error::limit(
                LimitKind::ObjectCount,
                "too many objects found while rebuilding xref",
            ));
        }
        match &obj {
            Object::Stream(s) => match s.dict.get(b"Type").and_then(Object::as_name) {
                Some(b"XRef") => merge_trailer_keys(&mut trailer, &s.dict),
                Some(b"ObjStm") => objstms.push((id.num, s.clone())),
                _ => {}
            },
            Object::Dict(d) if d.get(b"Type").and_then(Object::as_name) == Some(b"Catalog") => {
                catalog = Some(id)
            }
            Object::Dict(d)
                if pages_root.is_none()
                    && d.get(b"Type").and_then(Object::as_name) == Some(b"Pages")
                    && d.get(b"Parent").is_none() =>
            {
                pages_root = Some(id)
            }
            _ => {}
        }
    }

    // Classic trailers, later ones winning.
    let mut t = 0;
    while let Some(kw) = find_from(data, t, b"trailer") {
        t = kw.saturating_add(7);
        let mut parser = Parser::new(data, limits, &mut scratch);
        parser.set_pos(t);
        if let Ok(Object::Dict(d)) = parser.parse_object() {
            merge_trailer_keys(&mut trailer, &d);
        }
    }

    // Objects inside object streams are invisible to the byte scan (I4).
    let mut pending = Vec::new();
    // In an encrypted file the stream data is still ciphertext here; a
    // lenient decode could even "succeed" on it. Index those streams once
    // the document can decrypt them.
    if trailer.get(b"Encrypt").is_some() {
        pending.extend(objstms.iter().map(|(n, _)| *n));
        objstms.clear();
    }
    for (stream_num, stream) in objstms {
        let StreamData::Raw { offset, len } = stream.data else {
            continue;
        };
        let raw = data
            .get(offset..offset.saturating_add(len))
            .unwrap_or_default();
        let Ok(decoded) = filters::decode(
            raw,
            &stream.dict,
            limits.max_stream_decoded,
            offset,
            &mut scratch,
        ) else {
            pending.push(stream_num);
            continue;
        };
        let Ok(header) = objstm::read_header(&decoded, &stream.dict, &mut scratch) else {
            pending.push(stream_num);
            continue;
        };
        for (index, e) in header.iter().enumerate() {
            let Ok(index) = u32::try_from(index) else {
                break;
            };
            entries.entry(e.num).or_insert(XrefEntry::Compressed {
                stream: stream_num,
                index,
            });
            if catalog.is_none() {
                let mut p = Parser::new(&decoded, limits, &mut scratch);
                p.set_pos(e.offset);
                if let Ok(Object::Dict(d)) = p.parse_object()
                    && d.get(b"Type").and_then(Object::as_name) == Some(b"Catalog")
                {
                    catalog = Some(ObjId::new(e.num, 0));
                }
            }
        }
    }

    let root_ok = trailer
        .get(b"Root")
        .and_then(Object::as_ref_id)
        .is_some_and(|r| entries.contains_key(&r.num));
    if !root_ok && let Some(cat) = catalog {
        trailer.insert(Name::from("Root"), Object::Ref(cat));
    }
    let size = entries
        .keys()
        .next_back()
        .map_or(0, |n| i64::from(*n).saturating_add(1));
    trailer.insert(Name::from("Size"), Object::Integer(size));
    Ok(Xref {
        entries,
        trailer,
        reconstructed: true,
        header_offset: 0,
        synthetic_root: None,
        pages_root,
        pending_objstms: pending,
    })
}

fn merge_trailer_keys(trailer: &mut Dict, from: &Dict) {
    for key in [&b"Root"[..], b"Info", b"ID", b"Encrypt"] {
        if let Some(v) = from.get(key) {
            trailer.insert(Name::new(key), v.clone());
        }
    }
}

/// Given the offset of an `obj` keyword, find the start of `N G` before it.
fn header_start(data: &[u8], kw: usize) -> Option<usize> {
    let mut p = kw;
    let back_ws = |p: &mut usize| {
        let s = *p;
        while *p > 0
            && data
                .get(p.saturating_sub(1))
                .copied()
                .is_some_and(is_whitespace)
        {
            *p = p.saturating_sub(1);
        }
        *p < s
    };
    let back_digits = |p: &mut usize| {
        let s = *p;
        while *p > 0
            && data
                .get(p.saturating_sub(1))
                .is_some_and(u8::is_ascii_digit)
        {
            *p = p.saturating_sub(1);
        }
        *p < s
    };
    if !(back_ws(&mut p) && back_digits(&mut p) && back_ws(&mut p) && back_digits(&mut p)) {
        return None;
    }
    let before_ok = p == 0
        || data
            .get(p.saturating_sub(1))
            .is_some_and(|b| !is_regular(*b));
    before_ok.then_some(p)
}
