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
use crate::error::Diagnostics;
use crate::lexer::{Lexer, Token};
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
    codes: HashMap<ObjId, BTreeSet<u32>>,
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
}

#[derive(Clone)]
enum Operand {
    Name(Name),
    Str(Vec<u8>),
    Strs(Vec<Vec<u8>>),
    Other,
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
                set.extend(s.iter().map(|b| u32::from(*b)));
            }
            Kind::Identity => {
                let set = self.codes.entry(f).or_default();
                set.extend(
                    s.as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u32::from(u16::from_be_bytes(*c))),
                );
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
        let mut diag = Diagnostics::new(false, 0);
        let mut lx = Lexer::new(content);
        let mut font = font;
        let mut stack: Vec<Option<ObjId>> = Vec::new();
        let mut ops: Vec<Operand> = Vec::new();
        // Array being built (TJ), and nesting of dictionaries / arrays.
        let mut arr: Option<Vec<Vec<u8>>> = None;
        let mut dict_depth = 0usize;
        loop {
            let tok = match lx.next_token(&mut diag) {
                Ok(t) => t,
                Err(_) => {
                    self.unsafe_all(&fonts, font);
                    return;
                }
            };
            if dict_depth > 0 {
                match tok {
                    Token::DictOpen => dict_depth = dict_depth.saturating_add(1),
                    Token::DictClose => dict_depth = dict_depth.saturating_sub(1),
                    Token::Eof => return,
                    _ => {}
                }
                if dict_depth == 0 {
                    ops.push(Operand::Other);
                }
                continue;
            }
            match tok {
                Token::Eof => return,
                Token::DictOpen => dict_depth = 1,
                Token::ArrayOpen => arr = Some(Vec::new()),
                Token::ArrayClose => {
                    ops.push(arr.take().map_or(Operand::Other, Operand::Strs));
                }
                Token::String(s) => match &mut arr {
                    Some(a) => a.push(s.bytes),
                    None => ops.push(Operand::Str(s.bytes)),
                },
                Token::Name(n) if arr.is_none() => ops.push(Operand::Name(n)),
                Token::Keyword(k) if arr.is_none() => {
                    match k {
                        b"q" if stack.len() < 1024 => stack.push(font),
                        b"Q" => font = stack.pop().unwrap_or(font),
                        b"Tf" => {
                            font = ops
                                .iter()
                                .rev()
                                .find_map(|o| match o {
                                    Operand::Name(n) => Some(n.as_bytes().to_vec()),
                                    _ => None,
                                })
                                .and_then(|n| fonts.get(&n).copied());
                        }
                        b"gs" => {
                            if let Some(Operand::Name(n)) = ops.last()
                                && let Some(gs) = gstates
                                    .as_ref()
                                    .and_then(|g| self.dict(g.get(n.as_bytes())))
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
                        b"Tj" | b"'" | b"\"" => {
                            if let Some(Operand::Str(s)) = ops.last() {
                                let s = s.clone();
                                self.show(font, &s, &fonts);
                            }
                        }
                        b"TJ" => {
                            if let Some(Operand::Strs(a)) = ops.last() {
                                for s in a.clone() {
                                    self.show(font, &s, &fonts);
                                }
                            }
                        }
                        b"Do" => {
                            if let Some(Operand::Name(n)) = ops.last()
                                && let Some(Object::Ref(id)) =
                                    xobjects.as_ref().and_then(|x| x.get(n.as_bytes()))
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
                        b"BI" => crate::images::skip_inline_image(&mut lx),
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

/// Work out which TrueType programs can shrink, and the replacement objects.
pub(crate) fn plan(doc: &Document) -> Plan {
    let mut plan = Plan::default();
    let Ok(tree) = doc.page_tree() else {
        return plan;
    };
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
    };
    for page in &tree.pages {
        let res = w.dict(page.dict.get(b"Resources"));
        let mut content = Vec::new();
        let mut add = |o: &Object, ok: &mut bool| match doc.resolve(o) {
            Ok(Object::Stream(s)) => match doc.decoded(s) {
                Ok(d) => {
                    content.extend_from_slice(&d);
                    content.push(b'\n');
                }
                Err(_) => *ok = false,
            },
            Ok(Object::Null) => {}
            _ => *ok = false,
        };
        let mut ok = true;
        match page.dict.get(b"Contents").map(|c| doc.resolve(c)) {
            Some(Ok(Object::Array(a))) => {
                for o in a.clone() {
                    add(&o, &mut ok);
                }
            }
            Some(Ok(other)) => {
                let other = other.clone();
                add(&other, &mut ok);
            }
            _ => {}
        }
        if !ok {
            let fonts = w.fonts_of(res.as_ref());
            w.unsafe_all(&fonts, None);
        }
        w.walk(&content, res.as_ref(), None, 0);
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

    // Every font dictionary that uses each TrueType program, found by
    // scanning all objects: a program is only subset when all of them were
    // seen in walked resources and none is unsafe.
    // program → [(font dict, descriptor, descendant CIDFont)]
    let mut users: HashMap<ObjId, Vec<(ObjId, ObjId, Option<Dict>)>> = HashMap::new();
    // descriptor → objects allowed to refer to it (the font dictionaries
    // and referenced CIDFonts above).
    let mut holders: HashMap<ObjId, HashSet<ObjId>> = HashMap::new();
    let mut blocked: HashSet<ObjId> = std::mem::take(&mut w.blocked);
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
        let Ok(bytes) = doc.decoded(ps) else { continue };
        let Some(font) = ttf::Font::parse(&bytes) else {
            continue;
        };
        let mut glyphs: BTreeSet<u16> = BTreeSet::new();
        let mut ok = true;
        for (f, _, cid) in &fonts {
            let codes = w.codes.get(f).cloned().unwrap_or_default();
            match cid {
                Some(cd) => match doc.resolve(cd.get(b"CIDToGIDMap").unwrap_or(&Object::Null)) {
                    Ok(Object::Null) => {
                        glyphs.extend(codes.iter().filter_map(|c| u16::try_from(*c).ok()))
                    }
                    Ok(Object::Name(n)) if n.as_bytes() == b"Identity" => {
                        glyphs.extend(codes.iter().filter_map(|c| u16::try_from(*c).ok()));
                    }
                    Ok(Object::Stream(m)) => {
                        let Ok(map) = doc.decoded(m) else {
                            ok = false;
                            break;
                        };
                        for c in &codes {
                            let at = usize::try_from(*c).unwrap_or(usize::MAX).saturating_mul(2);
                            if let Some(&[a, b]) = map.get(at..at.saturating_add(2)) {
                                glyphs.insert(u16::from_be_bytes([a, b]));
                            }
                        }
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                },
                None => {
                    let Ok(Object::Dict(fd)) = doc.get(*f) else {
                        ok = false;
                        break;
                    };
                    let names = differences(doc, fd);
                    for c in &codes {
                        if simple_glyphs(&font, *c, &names, &mut glyphs).is_none() {
                            ok = false;
                            break;
                        }
                    }
                }
            }
        }
        if !ok {
            continue;
        }
        // Re-encoding costs more than it saves when subsetting removes
        // little (fonts that are already subsets): decide before building.
        let removed = font.removable(&glyphs);
        if removed < MIN_SAVING || removed.saturating_mul(20) < bytes.len() {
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
            Object::Stream(Stream {
                dict: pd,
                data: StreamData::Owned {
                    bytes: packed,
                    encoded: true,
                },
            }),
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
