//! Font subsetting on compress (#56, D41): find the glyphs each embedded
//! TrueType font program draws, then keep only those (`ttf`).
//!
//! Correctness first: a used glyph that goes missing breaks text, an extra
//! kept glyph costs a few bytes. So every content stream that can show text
//! is walked (pages, form XObjects, annotation appearances, tiling
//! patterns, Type 3 glyph procedures, soft-mask groups), codes map to
//! glyphs through every lookup a viewer might use, and a font is left alone
//! whenever anything is uncertain:
//! - it is in the interactive form's `/DR` (field edits may need any glyph)
//! - a content stream showing it, or holding it in its resources, fails to
//!   parse
//! - its encoding or CMap is not one handled here (simple fonts, and
//!   `Identity-H`/`-V` Type 0 fonts with an identity or stream `CIDToGIDMap`)
//! - a `/Differences` name resolves to no glyph
//! - its font program is shared with a font dictionary that was not seen
//!   in walked resources
//!
//! Font names are not changed: pdf.js groups extracted text by font name,
//! so adding or changing a subset tag changes the text it extracts (D41).

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::document::Document;
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};
use crate::ttf;

/// Deepest form / pattern / glyph-procedure nesting followed.
const MAX_DEPTH: usize = 32;
/// Smallest saving worth re-encoding a program for: at least this many
/// glyph and table bytes removed, and a twentieth of the program.
const MIN_SAVING: usize = 2048;
/// Most content bytes walked for one document (beyond: no subsetting).
const MAX_WALK_BYTES: usize = 512 << 20;

/// Replacement objects for a compressed save.
#[derive(Default)]
pub(crate) struct Plan {
    pub(crate) objects: HashMap<ObjId, Object>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// One-byte codes.
    Simple,
    /// Two-byte codes (Identity-H / Identity-V).
    Identity,
    /// Codes this module cannot split: the font is never subset.
    Other,
}

struct Walker<'d> {
    doc: &'d Document,
    /// Font dictionary → codes shown with it.
    codes: HashMap<ObjId, CodeSet>,
    /// Font dictionaries in any walked `/Font` resource dictionary.
    seen: HashSet<ObjId>,
    unsafe_fonts: HashSet<ObjId>,
    kinds: HashMap<ObjId, Kind>,
    /// Streams being walked (cycle guard), and patterns / glyph procedures
    /// already walked once.
    active: HashSet<ObjId>,
    done: HashSet<ObjId>,
    walked: usize,
    /// Giving up: too much content.
    abort: bool,
    /// Programs used by inline font dictionaries (untracked): never subset.
    blocked: HashSet<ObjId>,
    /// Font dictionaries of programs that may be subset.
    candidates: HashSet<ObjId>,
}

impl<'d> Walker<'d> {
    fn dict(&self, o: Option<&Object>) -> Option<Dict> {
        match self.doc.resolve(o?).ok()? {
            Object::Dict(d) => Some(d.clone()),
            Object::Stream(s) => Some(s.dict.clone()),
            _ => None,
        }
    }

    fn kind(&mut self, font: ObjId) -> Kind {
        if let Some(k) = self.kinds.get(&font) {
            return *k;
        }
        let k = match self.dict(Some(&Object::Ref(font))) {
            Some(d) => match d.get(b"Subtype").and_then(Object::as_name) {
                Some(b"Type0") => match self
                    .doc
                    .resolve(d.get(b"Encoding").unwrap_or(&Object::Null))
                {
                    Ok(Object::Name(n))
                        if matches!(n.as_bytes(), b"Identity-H" | b"Identity-V") =>
                    {
                        Kind::Identity
                    }
                    _ => Kind::Other,
                },
                _ => Kind::Simple,
            },
            None => Kind::Other,
        };
        self.kinds.insert(font, k);
        k
    }

    /// Font dictionaries of a resource dictionary: name → id. Inline font
    /// dictionaries have no id; their programs are marked unsafe.
    fn fonts_of(&mut self, res: Option<&Dict>) -> HashMap<Vec<u8>, ObjId> {
        let mut out = HashMap::new();
        let Some(fonts) = res.and_then(|r| self.dict(r.get(b"Font"))) else {
            return out;
        };
        for (k, v) in fonts.iter() {
            match v {
                Object::Ref(id) => {
                    self.seen.insert(*id);
                    out.insert(k.as_bytes().to_vec(), *id);
                }
                other => {
                    // An inline font dictionary: whatever program it uses
                    // is shared with something we cannot track.
                    if let Some(d) = self.dict(Some(other)) {
                        self.mark_dict_programs(&d);
                    }
                }
            }
        }
        out
    }

    /// Block every program an inline font dictionary uses: its text is
    /// counted against no font id, so those programs cannot be subset.
    fn mark_dict_programs(&mut self, d: &Dict) {
        let mut holders = vec![d.clone()];
        if let Ok(Object::Array(desc)) = self
            .doc
            .resolve(d.get(b"DescendantFonts").unwrap_or(&Object::Null))
            && let Some(cd) = self.dict(desc.first())
        {
            holders.push(cd);
        }
        for h in holders {
            if let Some(fd) = self.dict(h.get(b"FontDescriptor")) {
                for key in [&b"FontFile"[..], b"FontFile2", b"FontFile3"] {
                    if let Some(Object::Ref(p)) = fd.get(key) {
                        self.blocked.insert(*p);
                    }
                }
            }
        }
    }

    fn unsafe_all(&mut self, fonts: &HashMap<Vec<u8>, ObjId>, current: Option<ObjId>) {
        self.unsafe_fonts.extend(fonts.values().copied());
        self.unsafe_fonts.extend(current);
    }

    fn show(&mut self, font: Option<ObjId>, s: &[u8], fonts: &HashMap<Vec<u8>, ObjId>) {
        let Some(f) = font else {
            // Text with no font set: a viewer cannot render it either, but
            // stay safe with whatever this stream could reach.
            self.unsafe_fonts.extend(fonts.values().copied());
            return;
        };
        match self.kind(f) {
            Kind::Simple => {
                let set = self.codes.entry(f).or_default();
                for b in s {
                    set.insert(u16::from(*b));
                }
            }
            Kind::Identity => {
                let set = self.codes.entry(f).or_default();
                for c in s.as_chunks::<2>().0 {
                    set.insert(u16::from_be_bytes(*c));
                }
                // An odd trailing byte: unclear what a viewer does.
                if !s.len().is_multiple_of(2) {
                    self.unsafe_fonts.insert(f);
                }
            }
            Kind::Other => {
                self.unsafe_fonts.insert(f);
            }
        }
    }

    /// Patterns, soft-mask groups and Type 3 glyph procedures of a resource
    /// dictionary, walked once each whether or not they are used.
    fn side_streams(&mut self, res: Option<&Dict>, depth: usize) {
        let Some(res) = res else { return };
        let mut todo: Vec<(ObjId, Option<Dict>)> = Vec::new();
        if let Some(pats) = self.dict(res.get(b"Pattern")) {
            for (_, v) in pats.iter() {
                if let Object::Ref(id) = v {
                    todo.push((*id, None));
                }
            }
        }
        if let Some(gss) = self.dict(res.get(b"ExtGState")) {
            for (_, v) in gss.iter() {
                if let Some(gs) = self.dict(Some(v))
                    && let Some(sm) = self.dict(gs.get(b"SMask"))
                    && let Some(Object::Ref(g)) = sm.get(b"G")
                {
                    todo.push((*g, None));
                }
            }
        }
        if let Some(fonts) = self.dict(res.get(b"Font")) {
            for (_, v) in fonts.iter() {
                let Some(fd) = self.dict(Some(v)) else {
                    continue;
                };
                if fd.get(b"Subtype").and_then(Object::as_name) != Some(b"Type3") {
                    continue;
                }
                let own = self.dict(fd.get(b"Resources"));
                if let Some(procs) = self.dict(fd.get(b"CharProcs")) {
                    for (_, p) in procs.iter() {
                        if let Object::Ref(id) = p {
                            todo.push((*id, Some(own.clone().unwrap_or_else(|| res.clone()))));
                        }
                    }
                }
            }
        }
        for (id, res_override) in todo {
            if !self.done.insert(id) {
                continue;
            }
            let Ok(Object::Stream(s)) = self.doc.get(id) else {
                continue;
            };
            let s = s.clone();
            let own = res_override.or_else(|| self.dict(s.dict.get(b"Resources")));
            self.stream(id, &s, own.as_ref(), None, depth);
        }
    }

    /// Whether a stream with these resources and current font can show a
    /// glyph of a candidate font: a candidate in `/Font`, one set through
    /// an ExtGState, or the current font.
    fn relevant(
        &self,
        res: Option<&Dict>,
        font: Option<ObjId>,
        fonts: &HashMap<Vec<u8>, ObjId>,
    ) -> bool {
        if font.is_some_and(|f| self.candidates.contains(&f))
            || fonts.values().any(|f| self.candidates.contains(f))
        {
            return true;
        }
        let Some(gstates) = res.and_then(|r| self.dict(r.get(b"ExtGState"))) else {
            return false;
        };
        gstates.iter().any(|(_, v)| {
            self.dict(Some(v)).is_some_and(|gs| match gs.get(b"Font") {
                Some(Object::Array(a)) => match a.first() {
                    Some(Object::Ref(id)) => self.candidates.contains(id),
                    _ => true,
                },
                Some(_) => true,
                None => false,
            })
        })
    }

    /// Font dictionary ids of a resource dictionary's `/Font`, without
    /// recording them (for the relevance check before decoding).
    fn font_ids(&self, res: Option<&Dict>) -> HashMap<Vec<u8>, ObjId> {
        let Some(fonts) = res.and_then(|r| self.dict(r.get(b"Font"))) else {
            return HashMap::new();
        };
        fonts
            .iter()
            .filter_map(|(k, v)| v.as_ref_id().map(|id| (k.as_bytes().to_vec(), id)))
            .collect()
    }

    fn stream(
        &mut self,
        id: ObjId,
        s: &Stream,
        res: Option<&Dict>,
        font: Option<ObjId>,
        depth: usize,
    ) {
        if depth >= MAX_DEPTH || !self.active.insert(id) {
            return;
        }
        // Irrelevant streams are not decoded: walk() with no content still
        // records their fonts and walks their forms and side streams.
        if !self.relevant(res, font, &self.font_ids(res)) {
            self.walk(&[], res, font, depth);
            self.active.remove(&id);
            return;
        }
        match self.doc.decoded(s) {
            Ok(content) => self.walk(&content, res, font, depth),
            Err(_) => {
                let fonts = self.fonts_of(res);
                self.unsafe_all(&fonts, font);
            }
        }
        self.active.remove(&id);
    }

    fn walk(&mut self, content: &[u8], res: Option<&Dict>, font: Option<ObjId>, depth: usize) {
        self.walked = self.walked.saturating_add(content.len());
        if self.walked > MAX_WALK_BYTES {
            self.abort = true;
        }
        if self.abort {
            return;
        }
        let fonts = self.fonts_of(res);
        self.side_streams(res, depth.saturating_add(1));
        let xobjects = res.and_then(|r| self.dict(r.get(b"XObject")));
        let gstates = res.and_then(|r| self.dict(r.get(b"ExtGState")));
        if !self.relevant(res, font, &fonts) {
            if let Some(xo) = &xobjects {
                for (_, v) in xo.iter() {
                    let Object::Ref(id) = v else { continue };
                    let Ok(Object::Stream(s)) = self.doc.get(*id) else {
                        continue;
                    };
                    if s.dict.get(b"Subtype").and_then(Object::as_name) != Some(b"Form") {
                        continue;
                    }
                    let id = *id;
                    let s = s.clone();
                    let own = self.dict(s.dict.get(b"Resources"));
                    self.stream(id, &s, own.as_ref().or(res), None, depth.saturating_add(1));
                }
            }
            return;
        }
        let mut sc = Scanner {
            data: content,
            pos: 0,
        };
        let mut font = font;
        let mut stack: Vec<Option<ObjId>> = Vec::new();
        let mut ops: Vec<Operand<'_>> = Vec::new();
        // Array being built (TJ), and nesting of dictionaries.
        let mut arr: Option<Vec<RawStr<'_>>> = None;
        let mut dict_depth = 0usize;
        // Decoded text string, reused across operators.
        let mut text: Vec<u8> = Vec::new();
        loop {
            let Some(tok) = sc.next() else {
                self.unsafe_all(&fonts, font);
                return;
            };
            if dict_depth > 0 {
                match tok {
                    Tok::DictOpen => dict_depth = dict_depth.saturating_add(1),
                    Tok::DictClose => dict_depth = dict_depth.saturating_sub(1),
                    Tok::Eof => return,
                    _ => {}
                }
                if dict_depth == 0 {
                    ops.push(Operand::Other);
                }
                continue;
            }
            match tok {
                Tok::Eof => return,
                Tok::DictOpen => dict_depth = 1,
                Tok::ArrOpen => arr = Some(Vec::new()),
                Tok::ArrClose => ops.push(arr.take().map_or(Operand::Other, Operand::Strs)),
                Tok::Str(s) => match &mut arr {
                    Some(a) => a.push(s),
                    None => ops.push(Operand::Str(s)),
                },
                Tok::Name(n) if arr.is_none() => ops.push(Operand::Name(n)),
                Tok::Op(k) if arr.is_none() => {
                    match k {
                        b"q" if stack.len() < 1024 => stack.push(font),
                        b"Q" => font = stack.pop().unwrap_or(font),
                        b"Tf" => {
                            font = ops
                                .iter()
                                .rev()
                                .find_map(|o| match o {
                                    Operand::Name(n) => Some(decode_name(n)),
                                    _ => None,
                                })
                                .and_then(|n| fonts.get(&n).copied());
                        }
                        b"gs" => {
                            if let Some(Operand::Name(n)) = ops.last()
                                && let Some(gs) = gstates
                                    .as_ref()
                                    .and_then(|g| self.dict(g.get(&decode_name(n))))
                                && let Some(Object::Array(a)) = gs.get(b"Font")
                            {
                                match a.first() {
                                    Some(Object::Ref(id)) => {
                                        self.seen.insert(*id);
                                        font = Some(*id);
                                    }
                                    _ => self.unsafe_all(&fonts, font),
                                }
                            }
                        }
                        // Codes shown with a font no candidate uses do not
                        // matter: skip decoding them.
                        b"Tj" | b"'" | b"\"" | b"TJ"
                            if font.is_some_and(|f| !self.candidates.contains(&f)) => {}
                        b"Tj" | b"'" | b"\"" => {
                            if let Some(Operand::Str(s)) = ops.last() {
                                s.decode_into(&mut text);
                                self.show(font, &text, &fonts);
                            }
                        }
                        b"TJ" => {
                            if let Some(Operand::Strs(a)) = ops.last() {
                                for s in a {
                                    s.decode_into(&mut text);
                                    self.show(font, &text, &fonts);
                                }
                            }
                        }
                        b"Do" => {
                            if let Some(Operand::Name(n)) = ops.last()
                                && let Some(Object::Ref(id)) =
                                    xobjects.as_ref().and_then(|x| x.get(&decode_name(n)))
                                && let Ok(Object::Stream(s)) = self.doc.get(*id)
                                && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Form")
                            {
                                let id = *id;
                                let s = s.clone();
                                let own = self.dict(s.dict.get(b"Resources"));
                                // A form without resources uses its parent's.
                                let r = own.as_ref().or(res);
                                self.stream(id, &s, r, font, depth.saturating_add(1));
                            }
                        }
                        b"BI" => sc.skip_inline_image(),
                        _ => {}
                    }
                    ops.clear();
                }
                _ => {
                    if arr.is_none() {
                        ops.push(Operand::Other);
                    }
                }
            }
        }
    }
}

/// Character codes shown with one font: one bit per possible code (codes
/// are one or two bytes). Insertion is the walk's hottest operation.
struct CodeSet(Box<[u64; 1024]>);

impl Default for CodeSet {
    fn default() -> Self {
        CodeSet(Box::new([0; 1024]))
    }
}

impl CodeSet {
    fn insert(&mut self, c: u16) {
        if let Some(w) = self.0.get_mut(usize::from(c >> 6)) {
            *w |= 1 << (c & 63);
        }
    }

    fn iter(&self) -> impl Iterator<Item = u16> + '_ {
        (0u16..1024)
            .zip(self.0.iter())
            .filter(|(_, w)| **w != 0)
            .flat_map(|(i, w)| {
                (0u16..64)
                    .filter(move |b| w >> b & 1 == 1)
                    .map(move |b| i << 6 | b)
            })
    }
}

/// A string operand, decoded only when a text operator uses it.
#[derive(Clone, Copy)]
enum RawStr<'a> {
    /// Between the parentheses, escapes not yet resolved.
    Lit(&'a [u8]),
    /// Between the angle brackets.
    Hex(&'a [u8]),
}

impl RawStr<'_> {
    /// Decoded bytes, into `out` (cleared first) to reuse its allocation.
    fn decode_into(&self, out: &mut Vec<u8>) {
        out.clear();
        match self {
            RawStr::Lit(b) => decode_literal_into(b, out),
            RawStr::Hex(b) => decode_hex_into(b, out),
        }
    }
}

#[derive(Clone)]
enum Operand<'a> {
    Name(&'a [u8]),
    Str(RawStr<'a>),
    Strs(Vec<RawStr<'a>>),
    Other,
}

enum Tok<'a> {
    Name(&'a [u8]),
    Str(RawStr<'a>),
    Op(&'a [u8]),
    Num,
    ArrOpen,
    ArrClose,
    DictOpen,
    DictClose,
    Eof,
}

/// A content-stream scanner for font use (ISO 32000 7.2, 7.8.2): numbers
/// are skipped, not parsed, and strings and names are kept as slices. Only
/// what the walk needs; `None` on malformed input (unterminated string).
struct Scanner<'a> {
    data: &'a [u8],
    pos: usize,
}

fn is_ws(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

impl<'a> Scanner<'a> {
    fn at(&self, i: usize) -> Option<u8> {
        self.data.get(i).copied()
    }

    fn run_end(&self, from: usize) -> usize {
        let mut i = from;
        while let Some(b) = self.at(i) {
            if is_ws(b) || is_delim(b) {
                break;
            }
            i = i.saturating_add(1);
        }
        i
    }

    fn next(&mut self) -> Option<Tok<'a>> {
        loop {
            let Some(b) = self.at(self.pos) else {
                return Some(Tok::Eof);
            };
            if is_ws(b) {
                self.pos = self.pos.saturating_add(1);
                continue;
            }
            if b == b'%' {
                while let Some(c) = self.at(self.pos) {
                    if c == b'\n' || c == b'\r' {
                        break;
                    }
                    self.pos = self.pos.saturating_add(1);
                }
                continue;
            }
            break;
        }
        let start = self.pos;
        let b = self.at(start)?;
        let next = start.saturating_add(1);
        Some(match b {
            b'/' => {
                let end = self.run_end(next);
                self.pos = end;
                Tok::Name(self.data.get(next..end)?)
            }
            b'(' => {
                let mut depth = 1usize;
                let mut i = next;
                loop {
                    match self.at(i)? {
                        b'\\' => i = i.saturating_add(1),
                        b'(' => depth = depth.saturating_add(1),
                        b')' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    i = i.saturating_add(1);
                }
                self.pos = i.saturating_add(1);
                Tok::Str(RawStr::Lit(self.data.get(next..i)?))
            }
            b'<' if self.at(next) == Some(b'<') => {
                self.pos = next.saturating_add(1);
                Tok::DictOpen
            }
            b'<' => {
                let mut i = next;
                while self.at(i)? != b'>' {
                    i = i.saturating_add(1);
                }
                self.pos = i.saturating_add(1);
                Tok::Str(RawStr::Hex(self.data.get(next..i)?))
            }
            b'>' if self.at(next) == Some(b'>') => {
                self.pos = next.saturating_add(1);
                Tok::DictClose
            }
            b'[' => {
                self.pos = next;
                Tok::ArrOpen
            }
            b']' => {
                self.pos = next;
                Tok::ArrClose
            }
            b'>' | b')' | b'{' | b'}' => {
                self.pos = next;
                Tok::Num
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                self.pos = self.run_end(next);
                Tok::Num
            }
            _ => {
                let end = self.run_end(start);
                self.pos = end.max(next);
                Tok::Op(self.data.get(start..end)?)
            }
        })
    }

    /// Skip an inline image (`BI … ID <data> EI`): its data is binary.
    fn skip_inline_image(&mut self) {
        let data = self.data;
        let mut i = self.pos;
        while let Some(w) = data.get(i..i.saturating_add(3)) {
            if w.get(..2) == Some(b"ID") && w.get(2).copied().is_some_and(is_ws) {
                i = i.saturating_add(3);
                break;
            }
            i = i.saturating_add(1);
        }
        while let Some(w) = data.get(i..i.saturating_add(4)) {
            if w.first().copied().is_some_and(is_ws)
                && w.get(1..3) == Some(b"EI")
                && w.get(3).is_none_or(|&b| is_ws(b) || is_delim(b))
            {
                self.pos = i.saturating_add(3);
                return;
            }
            i = i.saturating_add(1);
        }
        self.pos = data.len();
    }
}

/// A name's bytes with `#xx` escapes resolved.
fn decode_name(raw: &[u8]) -> Vec<u8> {
    if !raw.contains(&b'#') {
        return raw.to_vec();
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while let Some(&b) = raw.get(i) {
        if b == b'#'
            && let (Some(h), Some(l)) = (
                raw.get(i.saturating_add(1)).and_then(|c| hex_val(*c)),
                raw.get(i.saturating_add(2)).and_then(|c| hex_val(*c)),
            )
        {
            out.push((h << 4) | l);
            i = i.saturating_add(3);
            continue;
        }
        out.push(b);
        i = i.saturating_add(1);
    }
    out
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(c.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Some(c.wrapping_sub(b'A').wrapping_add(10)),
        _ => None,
    }
}

/// Hex string body: whitespace ignored, an odd last digit padded with 0.
fn decode_hex_into(raw: &[u8], out: &mut Vec<u8>) {
    let mut high: Option<u8> = None;
    for d in raw.iter().filter_map(|c| hex_val(*c)) {
        match high.take() {
            Some(h) => out.push((h << 4) | d),
            None => high = Some(d),
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
    }
}

/// Literal string body with escapes resolved (ISO 32000 7.3.4.2).
fn decode_literal_into(raw: &[u8], out: &mut Vec<u8>) {
    let mut i = 0usize;
    while let Some(&b) = raw.get(i) {
        i = i.saturating_add(1);
        match b {
            b'\\' => {
                let Some(&e) = raw.get(i) else { break };
                i = i.saturating_add(1);
                match e {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'\r' => {
                        if raw.get(i) == Some(&b'\n') {
                            i = i.saturating_add(1);
                        }
                    }
                    b'\n' => {}
                    b'0'..=b'7' => {
                        let mut v = u32::from(e.wrapping_sub(b'0'));
                        for _ in 0..2 {
                            match raw.get(i) {
                                Some(&d @ b'0'..=b'7') => {
                                    v = v
                                        .wrapping_mul(8)
                                        .wrapping_add(u32::from(d.wrapping_sub(b'0')));
                                    i = i.saturating_add(1);
                                }
                                _ => break,
                            }
                        }
                        out.push((v & 0xFF) as u8);
                    }
                    other => out.push(other),
                }
            }
            // An unescaped end-of-line is read as a single LF.
            b'\r' => {
                if raw.get(i) == Some(&b'\n') {
                    i = i.saturating_add(1);
                }
                out.push(b'\n');
            }
            other => out.push(other),
        }
    }
}

/// Glyphs a simple TrueType font can draw for `code`: the union of every
/// lookup a viewer might use. `None` when a `/Differences` name resolves
/// to nothing.
fn simple_glyphs(
    font: &ttf::Font<'_>,
    code: u32,
    names: &HashMap<u32, Vec<u8>>,
    out: &mut BTreeSet<u16>,
) -> Option<()> {
    let c = code;
    // The code as a glyph ID (fonts without a usable cmap).
    if let Ok(g) = u16::try_from(c) {
        out.insert(g);
    }
    for (p, e, v) in [
        (3, 0, c),
        (3, 0, 0xF000 | c),
        (3, 0, 0xF100 | c),
        (3, 0, 0xF200 | c),
        (1, 0, c),
    ] {
        if let Some(g) = font.cmap_lookup(p, e, v) {
            out.insert(g);
        }
    }
    let idx = usize::try_from(c).unwrap_or(usize::MAX);
    let mut unicodes: Vec<u32> = vec![c];
    for table in [
        &crate::glyphnames::WIN_ANSI,
        &crate::glyphnames::MAC_ROMAN,
        &crate::glyphnames::STANDARD,
    ] {
        if let Some(&u) = table.get(idx)
            && u != 0
        {
            unicodes.push(u32::from(u));
        }
    }
    if let Some(name) = names.get(&c) {
        let by_name = font.post_glyph(name);
        let uni = crate::glyphnames::to_unicode(name);
        if by_name.is_none() && uni.is_none() && name.as_slice() != b".notdef" {
            return None;
        }
        out.extend(by_name);
        unicodes.extend(uni);
    }
    for u in unicodes {
        for (p, e) in [
            (3, 1),
            (3, 10),
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (0, 4),
            (0, 6),
        ] {
            if let Some(g) = font.cmap_lookup(p, e, u) {
                out.insert(g);
            }
        }
        // Viewers with only a Mac (1,0) or symbolic (3,0) table go through
        // the glyph name to its MacRoman code, or to the `post` name.
        if let Some(m) = crate::glyphnames::MAC_ROMAN
            .iter()
            .position(|&x| x != 0 && u32::from(x) == u)
            .and_then(|m| u32::try_from(m).ok())
        {
            for (p, e, v) in [(1, 0, m), (3, 0, m), (3, 0, 0xF000 | m)] {
                if let Some(g) = font.cmap_lookup(p, e, v) {
                    out.insert(g);
                }
            }
        }
        for name in crate::glyphnames::names_for(u) {
            out.extend(font.post_glyph(name.as_bytes()));
        }
    }
    Some(())
}

/// `/Differences` of a simple font's encoding: code → glyph name.
fn differences(doc: &Document, font: &Dict) -> HashMap<u32, Vec<u8>> {
    let mut out = HashMap::new();
    let Ok(Object::Dict(enc)) = doc.resolve(font.get(b"Encoding").unwrap_or(&Object::Null)) else {
        return out;
    };
    let Ok(Object::Array(diffs)) = doc.resolve(enc.get(b"Differences").unwrap_or(&Object::Null))
    else {
        return out;
    };
    let mut code: i64 = 0;
    for d in diffs {
        match d {
            Object::Integer(i) => code = *i,
            Object::Name(n) => {
                if let Ok(c) = u32::try_from(code) {
                    out.insert(c, n.as_bytes().to_vec());
                }
                code = code.saturating_add(1);
            }
            _ => {}
        }
    }
    out
}

/// Every reference inside an object, however deeply nested.
fn collect_refs(o: &Object, out: &mut Vec<ObjId>, depth: usize) {
    if depth > 64 {
        return;
    }
    match o {
        Object::Ref(id) => out.push(*id),
        Object::Array(a) => a
            .iter()
            .for_each(|x| collect_refs(x, out, depth.saturating_add(1))),
        Object::Dict(d) => d
            .iter()
            .for_each(|(_, v)| collect_refs(v, out, depth.saturating_add(1))),
        Object::Stream(s) => s
            .dict
            .iter()
            .for_each(|(_, v)| collect_refs(v, out, depth.saturating_add(1))),
        _ => {}
    }
}

/// Font dictionaries using one TrueType program: (font dict, descriptor,
/// descendant CIDFont).
type Users = Vec<(ObjId, ObjId, Option<Dict>)>;

/// Glyph IDs of `font` shown through `fonts`, from the codes collected so
/// far. `None` when a code cannot be mapped (the program is then kept).
fn used_glyphs(
    doc: &Document,
    font: &ttf::Font<'_>,
    fonts: &Users,
    codes: &HashMap<ObjId, CodeSet>,
) -> Option<BTreeSet<u16>> {
    let empty = CodeSet::default();
    let mut glyphs: BTreeSet<u16> = BTreeSet::new();
    for (f, _, cid) in fonts {
        let codes = codes.get(f).unwrap_or(&empty);
        match cid {
            Some(cd) => match doc.resolve(cd.get(b"CIDToGIDMap").unwrap_or(&Object::Null)) {
                Ok(Object::Null) => glyphs.extend(codes.iter()),
                Ok(Object::Name(n)) if n.as_bytes() == b"Identity" => {
                    glyphs.extend(codes.iter());
                }
                Ok(Object::Stream(m)) => {
                    let map = doc.decoded(m).ok()?;
                    for c in codes.iter() {
                        let at = usize::from(c).saturating_mul(2);
                        if let Some(&[a, b]) = map.get(at..at.saturating_add(2)) {
                            glyphs.insert(u16::from_be_bytes([a, b]));
                        }
                    }
                }
                _ => return None,
            },
            None => {
                let Ok(Object::Dict(fd)) = doc.get(*f) else {
                    return None;
                };
                let names = differences(doc, fd);
                for c in codes.iter() {
                    simple_glyphs(font, u32::from(c), &names, &mut glyphs)?;
                }
            }
        }
    }
    Some(glyphs)
}

/// Re-encoding costs more than it saves when subsetting removes little
/// (fonts that are already subsets).
fn worth_subsetting(font: &ttf::Font<'_>, keep: &BTreeSet<u16>, len: usize) -> bool {
    let removed = font.removable(keep);
    removed >= MIN_SAVING && removed.saturating_mul(20) >= len
}

/// Content walked between checks for programs that can no longer shrink.
const PRUNE_EVERY: usize = 1 << 20;
/// Pages between the ones walked first (see `plan`).
const PAGE_STRIDE: usize = 16;
/// Content walked before the first such check.
const FIRST_PRUNE: usize = 64 << 10;
/// Most content bytes walked per font byte that subsetting could still
/// save, once that saving is under 1% of the file. A saving that matters
/// for the file is always worth the walk; a few kilobytes of a long book
/// are not.
const WALK_PER_BYTE_SAVED: usize = 64;

/// Work out which TrueType programs can shrink, and the replacement objects.
#[inline(never)] // D195: out of line, cold on a first call
pub(crate) fn plan(doc: &Document) -> Plan {
    let mut plan = Plan::default();
    let Ok(tree) = doc.page_tree() else {
        return plan;
    };
    // Every font dictionary that uses each TrueType program, found by
    // scanning all objects: a program is only subset when all of them were
    // seen in walked resources and none is unsafe.
    // program → [(font dict, descriptor, descendant CIDFont)]
    let mut users: HashMap<ObjId, Users> = HashMap::new();
    // descriptor → objects allowed to refer to it (the font dictionaries
    // and referenced CIDFonts above).
    let mut holders: HashMap<ObjId, HashSet<ObjId>> = HashMap::new();
    let mut blocked: HashSet<ObjId> = HashSet::new();
    for id in doc.object_ids() {
        let Ok(Object::Dict(d)) = doc.get(id) else {
            continue;
        };
        let (cid, holder, fd_holder) = match d.get(b"Subtype").and_then(Object::as_name) {
            Some(b"TrueType") => (None, id, d.clone()),
            Some(b"Type0") => {
                let desc = match doc.resolve(d.get(b"DescendantFonts").unwrap_or(&Object::Null)) {
                    Ok(Object::Array(a)) => a.first().cloned(),
                    _ => None,
                };
                // The descendant may be referenced or inline.
                let (holder, cd) = match &desc {
                    Some(Object::Ref(c)) => match doc.get(*c) {
                        Ok(Object::Dict(cd)) => (*c, cd.clone()),
                        _ => continue,
                    },
                    Some(Object::Dict(cd)) => (id, cd.clone()),
                    _ => continue,
                };
                if cd.get(b"Subtype").and_then(Object::as_name) != Some(b"CIDFontType2") {
                    continue;
                }
                (Some(cd.clone()), holder, cd)
            }
            _ => continue,
        };
        let Some(Object::Ref(desc)) = fd_holder.get(b"FontDescriptor") else {
            continue;
        };
        let Ok(Object::Dict(dd)) = doc.get(*desc) else {
            continue;
        };
        let Some(Object::Ref(prog)) = dd.get(b"FontFile2") else {
            continue;
        };
        users.entry(*prog).or_default().push((id, *desc, cid));
        holders.entry(*desc).or_default().insert(holder);
    }
    // Safety net: every object that refers to a descriptor or a program,
    // however deeply, must be one accounted for above. Anything else (an
    // inline font dictionary, a shape not handled here) blocks the program.
    let descs: HashMap<ObjId, ObjId> = users
        .iter()
        .flat_map(|(p, us)| us.iter().map(|(_, d, _)| (*d, *p)))
        .collect();
    for id in doc.object_ids() {
        let Ok(obj) = doc.get(id) else { continue };
        let mut refs = Vec::new();
        collect_refs(obj, &mut refs, 0);
        for r in refs {
            if let Some(prog) = descs.get(&r)
                && !holders.get(&r).is_some_and(|h| h.contains(&id))
            {
                blocked.insert(*prog);
            }
            if users.contains_key(&r) && !descs.get(&id).is_some_and(|p| *p == r) {
                blocked.insert(r);
            }
        }
    }

    // Programs that could not shrink enough even with every glyph unused
    // (already tight subsets) are not candidates: no walk needed for them.
    // The decoded programs are kept for the subsetting below.
    let mut decoded: HashMap<ObjId, Vec<u8>> = HashMap::new();
    for prog in users.keys() {
        if blocked.contains(prog) {
            continue;
        }
        let bytes = match doc.get(*prog) {
            Ok(Object::Stream(ps)) => doc.decoded(ps).ok(),
            _ => None,
        };
        let worth = bytes
            .as_deref()
            .and_then(ttf::Font::parse)
            .is_some_and(|f| {
                let most = f.removable(&BTreeSet::new());
                most >= MIN_SAVING
                    && most.saturating_mul(20) >= bytes.as_deref().map_or(0, <[u8]>::len)
            });
        match (worth, bytes) {
            (true, Some(b)) => {
                decoded.insert(*prog, b);
            }
            _ => {
                blocked.insert(*prog);
            }
        }
    }
    // Nothing to subset: skip walking the content.
    if users.keys().all(|p| blocked.contains(p)) {
        return plan;
    }
    // Font dictionaries whose glyphs matter; streams that cannot reach one
    // are not lexed.
    let candidates: HashSet<ObjId> = users
        .iter()
        .filter(|(p, _)| !blocked.contains(p))
        .flat_map(|(_, us)| us.iter().map(|(f, _, _)| *f))
        .collect();
    let mut w = Walker {
        doc,
        codes: HashMap::new(),
        seen: HashSet::new(),
        unsafe_fonts: HashSet::new(),
        kinds: HashMap::new(),
        active: HashSet::new(),
        done: HashSet::new(),
        walked: 0,
        abort: false,
        blocked: HashSet::new(),
        candidates,
    };
    // Checks start early and double up to `PRUNE_EVERY`: most books show
    // every glyph of their fonts within the first few pages, and a short
    // book never reaches the first check otherwise.
    let mut next_prune = FIRST_PRUNE;
    // Every PAGE_STRIDE-th page first, then the rest: the sets collected
    // are the same in any order, but a sample spread over the whole book
    // finds a font's rarer glyphs (chapter titles, front and back matter)
    // early, so programs that cannot shrink are dropped sooner.
    let n = tree.pages.len();
    let order = (0..n)
        .step_by(PAGE_STRIDE)
        .chain((0..n).filter(|i| i % PAGE_STRIDE != 0));
    for page in order.filter_map(|i| tree.pages.get(i)) {
        // Glyph sets only grow and unsafe fonts stay unsafe, so a program
        // that cannot shrink now never will: stop walking for it, and stop
        // the whole walk once none is left (most books use nearly every
        // glyph of their embedded subsets).
        if w.walked >= next_prune {
            next_prune = w
                .walked
                .saturating_add(w.walked.clamp(FIRST_PRUNE, PRUNE_EVERY));
            let mut still = 0usize;
            for (prog, fonts) in &users {
                if blocked.contains(prog) {
                    continue;
                }
                // Bytes this program could still save; `None` = it cannot.
                let saving = if fonts.iter().any(|(f, _, _)| w.unsafe_fonts.contains(f)) {
                    None
                } else {
                    decoded.get(prog).and_then(|b| {
                        let font = ttf::Font::parse(b)?;
                        let g = used_glyphs(doc, &font, fonts, &w.codes)?;
                        worth_subsetting(&font, &g, b.len()).then(|| font.removable(&g))
                    })
                };
                match saving {
                    Some(n) => still = still.saturating_add(n),
                    None => {
                        blocked.insert(*prog);
                        for (f, _, _) in fonts {
                            w.candidates.remove(f);
                        }
                    }
                }
            }
            // Nothing left to gain, or what is left is negligible next to
            // the file while the walk already cost far more (a font gaining
            // its last glyphs slowly over a long book): keep every program
            // as it is.
            let negligible = still.saturating_mul(100) < doc.data().len();
            if w.candidates.is_empty()
                || (negligible && w.walked > still.saturating_mul(WALK_PER_BYTE_SAVED))
            {
                return plan;
            }
        }
        let res = w.dict(page.dict.get(b"Resources"));
        let relevant = w.relevant(res.as_ref(), None, &w.font_ids(res.as_ref()));
        let mut parts: Vec<Vec<u8>> = Vec::new();
        let mut add = |o: &Object, ok: &mut bool| match doc.resolve(o) {
            Ok(Object::Stream(s)) => match doc.decoded(s) {
                Ok(d) => parts.push(d),
                Err(_) => *ok = false,
            },
            Ok(Object::Null) => {}
            _ => *ok = false,
        };
        let mut ok = true;
        match page
            .dict
            .get(b"Contents")
            .map(|c| doc.resolve(c))
            .filter(|_| relevant)
        {
            Some(Ok(Object::Array(a))) => {
                for o in a {
                    add(o, &mut ok);
                }
            }
            Some(Ok(other)) => add(other, &mut ok),
            _ => {}
        }
        if !ok {
            let fonts = w.fonts_of(res.as_ref());
            w.unsafe_all(&fonts, None);
        }
        // The parts are walked as one stream, each ended by a newline (a
        // token may not span two parts). A single part, the common case,
        // is walked in place: no trailing whitespace changes its tokens.
        match parts.as_slice() {
            [one] => {
                w.walked = w.walked.saturating_add(1);
                w.walk(one, res.as_ref(), None, 0);
            }
            _ => {
                let len = parts.iter().map(|p| p.len().saturating_add(1)).sum();
                let mut content = Vec::with_capacity(len);
                for p in &parts {
                    content.extend_from_slice(p);
                    content.push(b'\n');
                }
                w.walk(&content, res.as_ref(), None, 0);
            }
        }
        // Annotation appearances (every state of N, R and D).
        if let Ok(Object::Array(annots)) =
            doc.resolve(page.dict.get(b"Annots").unwrap_or(&Object::Null))
        {
            for a in annots.clone() {
                let Some(ad) = w.dict(Some(&a)) else { continue };
                let Some(ap) = w.dict(ad.get(b"AP")) else {
                    continue;
                };
                for key in [&b"N"[..], b"R", b"D"] {
                    let mut streams: Vec<ObjId> = Vec::new();
                    match ap.get(key) {
                        Some(Object::Ref(id)) => match doc.get(*id) {
                            Ok(Object::Stream(_)) => streams.push(*id),
                            Ok(Object::Dict(states)) => {
                                streams.extend(states.iter().filter_map(|(_, v)| v.as_ref_id()));
                            }
                            _ => {}
                        },
                        Some(Object::Dict(states)) => {
                            streams.extend(states.iter().filter_map(|(_, v)| v.as_ref_id()));
                        }
                        _ => {}
                    }
                    for id in streams {
                        if let Ok(Object::Stream(s)) = doc.get(id) {
                            let s = s.clone();
                            let own = w.dict(s.dict.get(b"Resources"));
                            w.stream(id, &s, own.as_ref(), None, 1);
                        }
                    }
                }
            }
        }
    }
    if w.abort {
        return plan;
    }
    // Fonts the interactive form may draw with.
    if let Ok(cat) = doc.catalog()
        && let Some(acro) = w.dict(cat.get(b"AcroForm"))
        && let Some(dr) = w.dict(acro.get(b"DR"))
        && let Some(fonts) = w.dict(dr.get(b"Font"))
    {
        w.unsafe_fonts
            .extend(fonts.iter().filter_map(|(_, v)| v.as_ref_id()));
    }

    blocked.extend(std::mem::take(&mut w.blocked));

    for (prog, fonts) in users {
        if blocked.contains(&prog)
            || fonts
                .iter()
                .any(|(f, _, _)| !w.seen.contains(f) || w.unsafe_fonts.contains(f))
        {
            continue;
        }
        let Ok(Object::Stream(ps)) = doc.get(prog) else {
            continue;
        };
        let Some(bytes) = decoded.remove(&prog) else {
            continue;
        };
        let Some(font) = ttf::Font::parse(&bytes) else {
            continue;
        };
        let Some(glyphs) = used_glyphs(doc, &font, &fonts, &w.codes) else {
            continue;
        };
        // Re-encoding costs more than it saves when subsetting removes
        // little (fonts that are already subsets): decide before building.
        if !worth_subsetting(&font, &glyphs, bytes.len()) {
            continue;
        }
        let Some(small) = font.subset(&glyphs) else {
            continue;
        };
        let mut pd = ps.dict.clone();
        pd.insert(
            Name::from("Length1"),
            Object::Integer(i64::try_from(small.len()).unwrap_or(i64::MAX)),
        );
        // Deflated here at the default level: compress keeps a stream whose
        // zlib header says it is already well compressed, whereas handing
        // over decoded bytes would re-deflate every program at level 9
        // (several times slower on files with hundreds of fonts).
        pd.remove(b"DecodeParms");
        pd.remove(b"DP");
        pd.insert(
            Name::from("Filter"),
            Object::Name(Name::from("FlateDecode")),
        );
        let packed = crate::flate::deflate_zlib(&small);
        // Only when it beats the program as stored (already-subset fonts
        // deflated at a higher level can come out larger).
        if doc.raw(ps).is_ok_and(|raw| packed.len() >= raw.len()) {
            continue;
        }
        plan.objects.insert(
            prog,
            Object::Stream(Box::new(Stream {
                dict: pd,
                data: StreamData::Owned {
                    bytes: packed,
                    encoded: true,
                },
            })),
        );
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::OpenOptions;

    fn fixture(name: &str) -> Document {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/generated")
            .join(name);
        let data = std::fs::read(&p).unwrap_or_default();
        Document::open(data, OpenOptions::default())
            .unwrap_or_else(|_| Document::empty(OpenOptions::default()))
    }

    /// The subset program of `doc` and the original, both parsed.
    fn programs(doc: &Document, plan: &Plan) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        for (id, obj) in &plan.objects {
            if let (Object::Stream(new), Ok(Object::Stream(old))) = (obj, doc.get(*id))
                && let (Ok(n), Ok(o)) = (doc.decoded(new), doc.decoded(old))
            {
                out.push((o, n));
            }
        }
        out
    }

    #[test]
    fn a_program_shared_with_an_inline_cidfont_keeps_both_fonts_glyphs() {
        let doc = fixture("fonts-truetype-shared-inline.pdf");
        let plan = plan(&doc);
        let progs = programs(&doc, &plan);
        assert_eq!(progs.len(), 1, "the shared program is subset");
        let (old, new) = &progs[0];
        let (o, n) = (ttf::Font::parse(old), ttf::Font::parse(new));
        let (Some(o), Some(n)) = (o, n) else {
            panic!("programs parse");
        };
        // "Hello" through the simple font, "xyz" through the Type 0 font.
        for ch in "Helloxyz".chars() {
            let g = o.cmap_lookup(3, 1, u32::from(ch)).unwrap_or(0);
            assert!(g != 0, "{ch} is in the font");
            assert!(!n.glyph_bytes(g).is_empty(), "{ch} (glyph {g}) kept");
            // Same bytes, plus at most 3 zero bytes of alignment padding.
            let (nb, ob) = (n.glyph_bytes(g), o.glyph_bytes(g));
            assert!(
                nb.starts_with(ob) && nb.len() - ob.len() < 4,
                "{ch} unchanged"
            );
            assert!(nb[ob.len()..].iter().all(|b| *b == 0), "{ch} padding");
        }
        let unused = o.cmap_lookup(3, 1, u32::from('Q')).unwrap_or(0);
        assert!(
            n.glyph_bytes(unused).is_empty(),
            "an unused glyph is emptied"
        );
    }

    #[test]
    fn form_fonts_are_never_subset() {
        let doc = fixture("fonts-truetype-acroform.pdf");
        assert!(plan(&doc).objects.is_empty());
    }
}
