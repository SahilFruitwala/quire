//! Grayscale content on save (#207, D146): the colours of text, vector art,
//! shadings and annotations turned to gray, so that with D134's image
//! conversion a page reads as gray throughout.
//!
//! **Gray value.** D134's mapping, so images and vectors agree: Rec. 601
//! luma (0.299 R + 0.587 G + 0.114 B) of RGB components as written (Cal
//! RGB taken as sRGB); CMYK (device or Cal) through the renderer's
//! DeviceCMYK conversion (D71), with black-point compensation so that
//! 100% K is black (`cmyk_gray`); CalGray and ICC-based gray as they are.
//! A CMYK profile is compensated by its own 100% K.
//! ICC-based colour, Lab, Indexed, Separation and DeviceN go through the
//! renderer to sRGB (their profile, lookup table or tint transform), then
//! luma: unlike images (D134), an ICC-based colour isn't taken as written,
//! as its profile may not be RGB at all (a tint transform into a Lab-based
//! profile, found on tier C).
//!
//! **Content.** In page content, form XObjects, coloured tiling patterns, Type 3 glyph procedures and annotation
//! appearances: `rg`/`RG` and `k`/`K` become `g`/`G`; `cs`/`CS` naming a
//! colour space other than a gray one becomes `/DeviceGray cs`, followed
//! by the gray of the space's initial colour when that isn't black; and
//! `sc`/`scn`/`SC`/`SCN` in such a space become `g`/`G`. The colour space
//! is followed through `q` and `Q`. Content drawn from elsewhere (a form,
//! a pattern, a glyph) starts with its space unknown and reads `sc`
//! operands by their count, as its caller's colour operators have already
//! become gray. A stream drawn in two places that would be rewritten
//! differently (a form without resources drawn with two resource
//! dictionaries that name colours differently) is left as written. A page
//! whose streams split an operation between them is read as one stream,
//! as readers do, and written back as one when the streams are its own;
//! otherwise it is left as written.
//!
//! **Left as written:** pattern spaces (the pattern itself is converted:
//! a coloured tiling pattern's content, a shading pattern's shading), the
//! colour of an uncoloured tiling pattern (it names a colour space of its
//! own, `[/Pattern /DeviceRGB]`, that would need a new resource), colour
//! spaces whose colorants are all `/None` (they paint nothing), soft-mask
//! groups (they give only alpha), inline images and image XObjects (those
//! are D134's).
//!
//! **Shadings** become DeviceGray. A function becomes a function of gray:
//! exactly for DeviceRGB and CalRGB when it is exponential or stitches exponential
//! ones (luma is linear); otherwise by sampling it (128 points per
//! stitched part) into stitched linear segments within half a level of
//! 8-bit gray. A function of two inputs (function-based shadings) becomes
//! a 33 × 33 sampled function in place, when only that shading uses it.
//! Mesh shadings without a function get gray vertex colours at the same
//! bit depth. `/Background` turns gray too.
//!
//! **Annotations and fields:** `/C` and `/IC` of annotations, the
//! `/BC` and `/BG` of widget appearance characteristics, and the colour
//! operators in `/DA` strings (fields, widgets and the AcroForm).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::content::{self, Op, number};
use crate::document::Document;
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};
use crate::render::colour::{ColourSpace, Special, cmyk_gray, compensate};
use crate::render::function::Function;

/// Rec. 601 luma weights, as D134.
const LUMA: [f64; 3] = [0.299, 0.587, 0.114];
/// Largest gray error, as a fraction of full scale, when a function is
/// sampled into linear segments: a third of an 8-bit level.
const SEGMENT_TOLERANCE: f64 = 1.0 / 765.0;
/// Samples per stitched part of a sampled function.
const SAMPLES: usize = 128;
/// Grid size of a two-input function sampled in place.
const GRID: usize = 33;
/// Nesting limit for descending into direct objects.
const MAX_DEPTH: usize = 32;
/// Graphics state nesting followed; deeper `q` share the last saved state.
const MAX_STACK: usize = 1024;

/// What a grayscale save writes differently.
#[derive(Default)]
pub(crate) struct Plan {
    /// Replacement objects (shadings, functions, annotations, resource
    /// dictionaries holding direct shadings), by object.
    pub(crate) objects: HashMap<ObjId, Object>,
    /// Replacement `/Resources` of streams whose direct resources hold a
    /// direct shading.
    pub(crate) resources: HashMap<ObjId, Object>,
    /// New decoded content, by stream; always written.
    pub(crate) content: HashMap<ObjId, Vec<u8>>,
}

/// Plan a grayscale save. `cleaned` is the clean plan (its pages are
/// already gray, and its replacement objects are the ones to convert);
/// `trimmed` holds D133's rewritten page streams, which are converted in
/// their place.
#[inline(never)] // D195: out of line, cold on a first call
pub(crate) fn plan(
    doc: &Document,
    cleaned: &crate::clean::Plan,
    trimmed: &HashMap<ObjId, Vec<u8>>,
) -> Plan {
    let mut r = Recolor {
        doc,
        cleaned,
        out: HashMap::new(),
        queue: Vec::new(),
        seen: HashSet::new(),
        refs: HashMap::new(),
        combined: HashMap::new(),
        plan: Plan::default(),
    };
    r.pages(trimmed);
    while let Some((id, res)) = r.queue.pop() {
        r.child(id, res);
    }
    r.objects();
    let Recolor { out, mut plan, .. } = r;
    for (id, o) in out {
        if let Out::New(bytes) = o {
            plan.content.insert(id, bytes);
        }
    }
    plan
}

/// Convert the colour operators of a page's content, as a clean save
/// (D142) writes it. True when anything changed.
pub(crate) fn recolor_page(doc: &Document, ops: &mut Vec<Op>, res: Option<&Dict>) -> bool {
    recolor_ops(doc, ops, &mut State::page(), res)
}

// ---- gray values -------------------------------------------------------

fn luma([r, g, b]: [f64; 3]) -> f64 {
    LUMA[0] * r + LUMA[1] * g + LUMA[2] * b
}

fn unit(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// The gray of components `c` in `cs`, 0–1; `None` where nothing is
/// painted (a pattern, or colorants that are all `/None`).
pub(crate) fn gray_of(cs: &ColourSpace, c: &[f64]) -> Option<f64> {
    let at = |i: usize| unit(c.get(i).copied().unwrap_or(0.0));
    match cs {
        ColourSpace::Gray => Some(at(0)),
        ColourSpace::Rgb => Some(luma([at(0), at(1), at(2)])),
        ColourSpace::Cmyk => Some(cmyk_gray(at(0), at(1), at(2), at(3))),
        // A CMYK profile gets the same black point: its own 100% K.
        ColourSpace::Icc { profile, .. } if profile.components() == 4 => {
            let gray = |c: &[f64]| cs.to_device(c).map(|d| luma(d.to_srgb()));
            Some(compensate(gray(c)?, gray(&[0.0, 0.0, 0.0, 1.0])?))
        }
        ColourSpace::Indexed {
            base,
            hival,
            lookup,
        } if !matches!(**base, ColourSpace::Lab { .. }) => {
            let v = c.first().copied().filter(|v| v.is_finite()).unwrap_or(0.0);
            let i = v.round().clamp(0.0, *hival as f64) as usize;
            let n = base.components();
            let start = i.saturating_mul(n);
            let entry = lookup.get(start..start.saturating_add(n))?;
            let comps: Vec<f64> = entry.iter().map(|b| f64::from(*b) / 255.0).collect();
            gray_of(base, &comps)
        }
        ColourSpace::Special {
            kind: Special::None,
            ..
        }
        | ColourSpace::Pattern(_) => None,
        ColourSpace::Special {
            n,
            tint: Some((alt, f)),
            ..
        } => {
            let t: Vec<f64> = (0..*n).map(at).collect();
            let mut out = Vec::new();
            f.eval(&t, &mut out);
            out.resize(alt.components(), 0.0);
            gray_of(alt, &out)
        }
        _ => cs.to_device(c).map(|d| luma(d.to_srgb())),
    }
}

/// Already gray: nothing to convert.
fn is_gray(cs: &ColourSpace) -> bool {
    match cs {
        ColourSpace::Gray => true,
        ColourSpace::Icc { alt, .. } => matches!(**alt, ColourSpace::Gray),
        _ => false,
    }
}

/// Paints nothing, or isn't a colour: left alone.
fn is_kept(cs: &ColourSpace) -> bool {
    matches!(
        cs,
        ColourSpace::Pattern(_)
            | ColourSpace::Special {
                kind: Special::None,
                ..
            }
    )
}

/// Luma weights when gray is linear in the components as written.
fn linear(cs: &ColourSpace) -> Option<[f64; 3]> {
    match cs {
        ColourSpace::Rgb => Some(LUMA),
        _ => None,
    }
}

/// A gray level as written: 4 decimals, whole numbers as integers.
fn level(v: f64) -> Object {
    let r = (unit(v) * 10_000.0).round() / 10_000.0;
    if r == 0.0 {
        Object::Integer(0)
    } else if r == 1.0 {
        Object::Integer(1)
    } else {
        Object::Real(r)
    }
}

fn real(v: f64) -> Object {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        Object::Integer(v as i64)
    } else {
        Object::Real(v)
    }
}

fn nums(doc: &Document, o: Option<&Object>) -> Option<Vec<f64>> {
    match doc.resolve(o?).ok()? {
        Object::Array(a) => a
            .iter()
            .map(|v| doc.resolve(v).ok().and_then(number))
            .collect(),
        _ => None,
    }
}

fn name(n: &str) -> Object {
    Object::Name(Name::from(n))
}

// ---- content -------------------------------------------------------------

/// What `sc` operands are in.
#[derive(Clone)]
enum Space {
    /// A gray space (or one converted with `g`): nothing to do.
    Gray,
    /// A space whose `cs` became `/DeviceGray cs`.
    Convert(Rc<ColourSpace>),
    /// Left as written: patterns and colorants that paint nothing.
    Keep,
    /// Inherited from a caller: read operands by their count.
    Unknown,
}

struct State {
    fill: Space,
    stroke: Space,
    stack: Vec<(Space, Space)>,
}

impl State {
    fn page() -> State {
        State {
            fill: Space::Gray,
            stroke: Space::Gray,
            stack: Vec::new(),
        }
    }

    fn inherited() -> State {
        State {
            fill: Space::Unknown,
            stroke: Space::Unknown,
            stack: Vec::new(),
        }
    }
}

/// The gray of `v` read by its count: 3 RGB, 4 CMYK, otherwise nothing to
/// convert.
fn by_count(v: &[f64]) -> Option<f64> {
    match v.len() {
        3 => gray_of(&ColourSpace::Rgb, v),
        4 => gray_of(&ColourSpace::Cmyk, v),
        _ => None,
    }
}

fn all_nums(o: &[Object]) -> Option<Vec<f64>> {
    o.iter().map(number).collect()
}

/// Convert the colour operators in `ops`. True when anything changed.
fn recolor_ops(doc: &Document, ops: &mut Vec<Op>, st: &mut State, res: Option<&Dict>) -> bool {
    let mut changed = false;
    let mut out: Vec<Op> = Vec::with_capacity(ops.len());
    for op in ops.drain(..) {
        let operands = op.operands();
        let stroke = op.operator().first().is_some_and(u8::is_ascii_uppercase);
        let set = if stroke { &b"G"[..] } else { b"g" };
        let rep: Option<Vec<Op>> = match op.operator() {
            b"q" => {
                if st.stack.len() < MAX_STACK {
                    st.stack.push((st.fill.clone(), st.stroke.clone()));
                }
                None
            }
            b"Q" => {
                if let Some((f, s)) = st.stack.pop() {
                    st.fill = f;
                    st.stroke = s;
                }
                None
            }
            b"g" => {
                st.fill = Space::Gray;
                None
            }
            b"G" => {
                st.stroke = Space::Gray;
                None
            }
            b"rg" | b"RG" | b"k" | b"K" => {
                let want = if op.operator().eq_ignore_ascii_case(b"k") {
                    4
                } else {
                    3
                };
                let v = all_nums(operands).filter(|v| v.len() == want);
                match v.as_deref().and_then(by_count) {
                    Some(g) => {
                        if stroke {
                            st.stroke = Space::Gray;
                        } else {
                            st.fill = Space::Gray;
                        }
                        Some(vec![Op::new(set, vec![level(g)])])
                    }
                    None => None,
                }
            }
            b"cs" | b"CS" => match operands.last() {
                Some(o @ Object::Name(_)) => {
                    let cs = ColourSpace::resolve(doc, o, res);
                    let (space, rep) = if is_kept(&cs) {
                        (Space::Keep, None)
                    } else if is_gray(&cs) {
                        (Space::Gray, None)
                    } else {
                        let mut rep = vec![Op::new(op.operator(), vec![name("DeviceGray")])];
                        if let Some(g) = gray_of(&cs, &cs.initial())
                            && level(g) != Object::Integer(0)
                        {
                            rep.push(Op::new(set, vec![level(g)]));
                        }
                        (Space::Convert(Rc::new(cs)), Some(rep))
                    };
                    if stroke {
                        st.stroke = space;
                    } else {
                        st.fill = space;
                    }
                    rep
                }
                _ => None,
            },
            b"sc" | b"scn" | b"SC" | b"SCN" => {
                let space = if stroke { &st.stroke } else { &st.fill };
                let v = match operands.last() {
                    Some(Object::Name(_)) => None,
                    _ => all_nums(operands),
                };
                let g = match (space, v) {
                    (Space::Keep, _) | (_, None) => None,
                    (Space::Convert(cs), Some(v)) if v.len() == cs.components() => gray_of(cs, &v),
                    (_, Some(v)) => by_count(&v),
                };
                g.map(|g| vec![Op::new(set, vec![level(g)])])
            }
            _ => None,
        };
        match rep {
            Some(r) => {
                changed = true;
                out.extend(r);
            }
            None => out.push(op),
        }
    }
    *ops = out;
    changed
}

/// The colour operators of a `/DA` string turned gray.
fn recolor_da(doc: &Document, s: &[u8]) -> Option<Vec<u8>> {
    let mut ops = content::parse(s);
    if !recolor_ops(doc, &mut ops, &mut State::page(), None) {
        return None;
    }
    let mut b = content::write(&ops);
    while b.last().is_some_and(u8::is_ascii_whitespace) {
        b.pop();
    }
    Some(b)
}

// ---- the walk ------------------------------------------------------------

/// The rewrite of one stream over all the places it is drawn.
#[derive(PartialEq)]
enum Out {
    Same,
    New(Vec<u8>),
    /// Drawn in places that would rewrite it differently: left as written.
    Conflict,
}

struct Recolor<'a> {
    doc: &'a Document,
    cleaned: &'a crate::clean::Plan,
    out: HashMap<ObjId, Out>,
    /// Streams with content still to convert, with the resources they use.
    queue: Vec<(ObjId, Option<&'a Dict>)>,
    /// (stream, resources) pairs queued.
    seen: HashSet<(ObjId, usize)>,
    /// References to each object from the objects a save writes.
    refs: HashMap<ObjId, usize>,
    /// Pages whose content streams were combined into their first one.
    combined: HashMap<ObjId, ObjId>,
    plan: Plan,
}

fn res_of<'a>(doc: &'a Document, o: Option<&'a Object>) -> Option<&'a Dict> {
    match doc.resolve(o?).ok()? {
        Object::Dict(d) => Some(d),
        _ => None,
    }
}

/// A page's resources, inherited through the page tree, as they live in
/// the document.
fn page_res(doc: &Document, page: ObjId) -> Option<&Dict> {
    let mut id = page;
    for _ in 0..64 {
        let d = doc.get(id).ok()?.as_dict()?;
        match d.get(b"Resources") {
            Some(Object::Null) | None => {}
            Some(r) => return res_of(doc, Some(r)),
        }
        id = d.get(b"Parent")?.as_ref_id()?;
    }
    None
}

fn dict_of(o: &Object) -> Option<&Dict> {
    match o {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Decoded data of a stream; `None` for external data or a failed decode.
fn decode(doc: &Document, s: &Stream) -> Option<Vec<u8>> {
    if s.dict.get(b"F").is_some_and(|f| !matches!(f, Object::Null)) {
        return None;
    }
    doc.decoded_whole(s).ok()
}

fn content_ids(doc: &Document, page: &crate::pagetree::Page) -> Option<Vec<ObjId>> {
    let one = |o: &Object| match o {
        Object::Ref(id) if matches!(doc.get(*id), Ok(Object::Stream(_))) => Some(*id),
        _ => None,
    };
    match page.dict.get(b"Contents")? {
        Object::Array(a) => a.iter().map(one).collect(),
        Object::Ref(id) => match doc.get(*id).ok()? {
            Object::Stream(_) => Some(vec![*id]),
            Object::Array(a) => a.iter().map(one).collect(),
            _ => None,
        },
        _ => None,
    }
}

impl<'a> Recolor<'a> {
    fn record(&mut self, id: ObjId, new: Option<Vec<u8>>) {
        let new = new.map_or(Out::Same, Out::New);
        match self.out.get(&id) {
            None => {
                self.out.insert(id, new);
            }
            Some(o) if *o == new => {}
            Some(_) => {
                self.out.insert(id, Out::Conflict);
            }
        }
    }

    fn push(&mut self, id: ObjId, res: Option<&'a Dict>) {
        let key = res.map_or(0, |r| std::ptr::from_ref(r) as usize);
        if self.seen.insert((id, key)) {
            self.queue.push((id, res));
        }
    }

    fn pages(&mut self, trimmed: &HashMap<ObjId, Vec<u8>>) {
        let doc = self.doc;
        let Ok(pages) = doc.pages() else {
            return;
        };
        let lists: Vec<Vec<ObjId>> = pages
            .iter()
            .map(|p| content_ids(doc, p).unwrap_or_default())
            .collect();
        let mut uses: HashMap<ObjId, usize> = HashMap::new();
        for id in lists.iter().flatten() {
            let n = uses.entry(*id).or_insert(0);
            *n = n.saturating_add(1);
        }
        for (page, ids) in pages.iter().zip(&lists) {
            let res = page_res(doc, page.id);
            let rewrite = !self.cleaned.pages.contains(&page.id);
            let mut data: Vec<(ObjId, Vec<u8>)> = Vec::with_capacity(ids.len());
            for id in ids {
                let d = match trimmed.get(id) {
                    Some(d) => Some(d.clone()),
                    None => match doc.get(*id) {
                        Ok(Object::Stream(s)) => decode(doc, s),
                        _ => None,
                    },
                };
                match d {
                    Some(d) => data.push((*id, d)),
                    None => break,
                }
            }
            if data.len() != ids.len() {
                // Not all readable: left as written, what can be read
                // still drawn from.
                for (id, d) in &data {
                    self.discover(&content::parse(d), res);
                    self.out.insert(*id, Out::Conflict);
                }
                self.annotations(page);
                continue;
            }
            let parsed: Vec<Vec<Op>> = data.iter().map(|(_, d)| content::parse(d)).collect();
            // Operands running into the next stream: the streams can't be
            // read one by one.
            let split = parsed
                .iter()
                .take(parsed.len().saturating_sub(1))
                .any(|ops| ops.last().is_some_and(|op| op.operator().is_empty()));
            if !split {
                let mut st = State::page();
                for ((id, _), mut ops) in data.iter().zip(parsed) {
                    self.discover(&ops, res);
                    if rewrite {
                        let changed = recolor_ops(doc, &mut ops, &mut st, res);
                        self.record(*id, changed.then(|| content::write(&ops)));
                    }
                }
                self.annotations(page);
                continue;
            }
            // Read together, as readers do, and written as one stream when
            // the page's streams are its own (as clean combines them).
            let mut all = Vec::new();
            for (_, d) in &data {
                if !all.is_empty() {
                    all.push(b'\n');
                }
                all.extend_from_slice(d);
            }
            let mut ops = content::parse(&all);
            self.discover(&ops, res);
            let own = ids.iter().all(|id| uses.get(id).copied() == Some(1));
            let first = ids.first().copied();
            if rewrite
                && own
                && let Some(first) = first
                && recolor_ops(doc, &mut ops, &mut State::page(), res)
            {
                self.record(first, Some(content::write(&ops)));
                self.combined.insert(page.id, first);
            } else if rewrite {
                for id in ids {
                    self.out.insert(*id, Out::Conflict);
                }
            }
            self.annotations(page);
        }
    }

    fn annotations(&mut self, page: &crate::pagetree::Page) {
        let doc = self.doc;
        let Some(Object::Array(annots)) =
            page.dict.get(b"Annots").and_then(|a| doc.resolve(a).ok())
        else {
            return;
        };
        for a in annots {
            let Some(ap) = doc
                .resolve(a)
                .ok()
                .and_then(Object::as_dict)
                .and_then(|a| a.get(b"AP"))
                .and_then(|ap| doc.resolve(ap).ok())
                .and_then(Object::as_dict)
            else {
                continue;
            };
            for (_, v) in ap.iter() {
                let mut ids = Vec::new();
                match v {
                    Object::Ref(id) if matches!(doc.get(*id), Ok(Object::Stream(_))) => {
                        ids.push(*id);
                    }
                    other => {
                        if let Some(states) = doc.resolve(other).ok().and_then(Object::as_dict) {
                            ids.extend(states.iter().filter_map(|(_, s)| s.as_ref_id()));
                        }
                    }
                }
                for id in ids {
                    if let Ok(Object::Stream(s)) = doc.get(id) {
                        let res = res_of(doc, s.dict.get(b"Resources"));
                        self.push(id, res);
                    }
                }
            }
        }
    }

    /// The entry `key` / `name` of resources `res`.
    fn lookup(&self, res: Option<&'a Dict>, key: &[u8], n: &[u8]) -> Option<&'a Object> {
        let doc = self.doc;
        doc.resolve(res?.get(key)?).ok()?.as_dict()?.get(n)
    }

    /// Queue the content `ops` draws: forms, coloured tiling patterns and
    /// Type 3 glyphs. Soft masks are left as written: they give only
    /// alpha, from their group's own colour space.
    fn discover(&mut self, ops: &[Op], res: Option<&'a Dict>) {
        let doc = self.doc;
        for op in ops {
            let operands = op.operands();
            let first = operands.first().and_then(Object::as_name);
            match op.operator() {
                b"Do" => {
                    let Some(r) = first.and_then(|n| self.lookup(res, b"XObject", n)) else {
                        continue;
                    };
                    if let (Some(id), Ok(Object::Stream(s))) = (r.as_ref_id(), doc.resolve(r))
                        && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Form")
                    {
                        let own = res_of(doc, s.dict.get(b"Resources"));
                        self.push(id, own.or(res));
                    }
                }
                b"scn" | b"SCN" => {
                    let Some(r) = operands
                        .last()
                        .and_then(Object::as_name)
                        .and_then(|n| self.lookup(res, b"Pattern", n))
                    else {
                        continue;
                    };
                    if let (Some(id), Ok(Object::Stream(s))) = (r.as_ref_id(), doc.resolve(r))
                        && s.dict.get(b"PatternType").and_then(Object::as_integer) == Some(1)
                        && s.dict.get(b"PaintType").and_then(Object::as_integer) == Some(1)
                    {
                        let own = res_of(doc, s.dict.get(b"Resources"));
                        self.push(id, own.or(res));
                    }
                }
                b"Tf" => {
                    let Some(font) = first
                        .and_then(|n| self.lookup(res, b"Font", n))
                        .and_then(|f| doc.resolve(f).ok())
                        .and_then(Object::as_dict)
                    else {
                        continue;
                    };
                    if font.get(b"Subtype").and_then(Object::as_name) != Some(b"Type3") {
                        continue;
                    }
                    let own = res_of(doc, font.get(b"Resources")).or(res);
                    let Some(procs) = res_of(doc, font.get(b"CharProcs")) else {
                        continue;
                    };
                    let ids: Vec<ObjId> = procs.iter().filter_map(|(_, p)| p.as_ref_id()).collect();
                    for id in ids {
                        self.push(id, own);
                    }
                }
                _ => {}
            }
        }
    }

    /// Convert a stream drawn from other content, with `res`.
    fn child(&mut self, id: ObjId, res: Option<&'a Dict>) {
        let doc = self.doc;
        let Ok(Object::Stream(s)) = doc.get(id) else {
            return;
        };
        let Some(data) = decode(doc, s) else {
            return;
        };
        let mut ops = content::parse(&data);
        self.discover(&ops, res);
        let changed = recolor_ops(doc, &mut ops, &mut State::inherited(), res);
        self.record(id, changed.then(|| content::write(&ops)));
    }

    // ---- objects: shadings and annotation colours -------------------------

    /// An object as the save would otherwise write it.
    fn base(&self, id: ObjId) -> Option<&'a Object> {
        match self.cleaned.objects.get(&id) {
            Some(o) => Some(o),
            None => self.doc.get(id).ok(),
        }
    }

    /// Convert shadings and annotation colours in every object the save
    /// writes.
    fn objects(&mut self) {
        let doc = self.doc;
        let mut order = Vec::new();
        let mut seen: HashSet<ObjId> = HashSet::new();
        let mut stack: Vec<ObjId> = Vec::new();
        for k in [&b"Root"[..], b"Info"] {
            if let Some(id) = doc.trailer().get(k).and_then(Object::as_ref_id)
                && seen.insert(id)
            {
                stack.push(id);
            }
        }
        let mut refs = Vec::new();
        while let Some(id) = stack.pop() {
            order.push(id);
            refs.clear();
            if let Some(o) = self.base(id) {
                collect(o, &mut refs, 0);
            }
            if let Some(r) = self.cleaned.dicts.get(&id) {
                collect(&Object::Dict(r.clone()), &mut refs, 0);
            }
            for r in refs.drain(..) {
                let n = self.refs.entry(r).or_insert(0);
                *n = n.saturating_add(1);
                if seen.insert(r) {
                    stack.push(r);
                }
            }
        }
        crate::sortkey::sort_by_key(&mut order, |id| crate::sortkey::id_key(*id));
        for id in order {
            let Some(o) = self.base(id) else {
                continue;
            };
            if dict_of(o).is_some_and(|d| d.get(b"ShadingType").is_some()) {
                if let Some(n) = self.shading(o) {
                    self.plan.objects.insert(id, n);
                }
                continue;
            }
            match o {
                Object::Dict(d) => {
                    let sub = self.sub_dict(d, 0);
                    let d2 = sub.as_ref().unwrap_or(d);
                    let mut new = match (self.annotation(d2), sub) {
                        (Some(a), _) | (None, Some(a)) => Some(a),
                        (None, None) => None,
                    };
                    // A catalog's AcroForm, written in it.
                    let cur = new.as_ref().unwrap_or(d);
                    if let Some(Object::Dict(af)) = cur.get(b"AcroForm")
                        && let Some(af) = self.annotation(af)
                    {
                        new.get_or_insert_with(|| d.clone())
                            .insert(Name::from("AcroForm"), Object::Dict(af));
                    }
                    if let Some(first) = self.combined.get(&id) {
                        new.get_or_insert_with(|| d.clone())
                            .insert(Name::from("Contents"), Object::Ref(*first));
                    }
                    if let Some(n) = new {
                        self.plan.objects.insert(id, Object::Dict(n));
                    }
                }
                Object::Array(_) => {
                    if let Some(n) = self.sub(o, 0) {
                        self.plan.objects.insert(id, n);
                    }
                }
                Object::Stream(s) => {
                    let res = match self.cleaned.dicts.get(&id) {
                        Some(d) => d.get(b"Resources"),
                        None => s.dict.get(b"Resources"),
                    };
                    if let Some(r @ Object::Dict(_)) = res
                        && let Some(n) = self.sub(r, 0)
                    {
                        self.plan.resources.insert(id, n);
                    }
                }
                _ => {}
            }
        }
    }

    /// `o` with the direct shadings in it converted; `None` when none
    /// changed.
    fn sub(&mut self, o: &Object, depth: usize) -> Option<Object> {
        if depth > MAX_DEPTH {
            return None;
        }
        match o {
            Object::Dict(d) if d.get(b"ShadingType").is_some() => self.shading(o),
            Object::Dict(d) => self.sub_dict(d, depth).map(Object::Dict),
            Object::Array(a) => {
                let mut new: Option<Vec<Object>> = None;
                for (i, v) in a.iter().enumerate() {
                    if let Some(n) = self.sub(v, depth.saturating_add(1)) {
                        let arr = new.get_or_insert_with(|| a.clone());
                        if let Some(slot) = arr.get_mut(i) {
                            *slot = n;
                        }
                    }
                }
                new.map(Object::Array)
            }
            _ => None,
        }
    }

    fn sub_dict(&mut self, d: &Dict, depth: usize) -> Option<Dict> {
        let mut new: Option<Dict> = None;
        for (k, v) in d.iter() {
            if let Some(n) = self.sub(v, depth.saturating_add(1)) {
                new.get_or_insert_with(|| d.clone()).insert(k.clone(), n);
            }
        }
        new
    }

    /// An annotation's, field's or AcroForm's colours turned gray.
    fn annotation(&self, d: &Dict) -> Option<Dict> {
        let doc = self.doc;
        let mut new: Option<Dict> = None;
        if d.get(b"Rect").is_some() && d.get(b"Subtype").is_some() {
            for k in [&b"C"[..], b"IC"] {
                if let Some(g) = d.get(k).and_then(|c| colour_array(doc, c)) {
                    new.get_or_insert_with(|| d.clone()).insert(Name::new(k), g);
                }
            }
            if let Some(Object::Dict(mk)) = d.get(b"MK") {
                let mut mk2: Option<Dict> = None;
                for k in [&b"BC"[..], b"BG"] {
                    if let Some(g) = mk.get(k).and_then(|c| colour_array(doc, c)) {
                        mk2.get_or_insert_with(|| mk.clone())
                            .insert(Name::new(k), g);
                    }
                }
                if let Some(mk2) = mk2 {
                    new.get_or_insert_with(|| d.clone())
                        .insert(Name::from("MK"), Object::Dict(mk2));
                }
            }
        }
        if let Some(Object::String(s)) = d.get(b"DA")
            && let Some(b) = recolor_da(doc, &s.bytes)
        {
            new.get_or_insert_with(|| d.clone()).insert(
                Name::from("DA"),
                Object::String(PdfString {
                    bytes: b,
                    hex: false,
                }),
            );
        }
        new
    }

    // ---- shadings ----------------------------------------------------------

    /// A shading turned DeviceGray; `None` when it is gray already or
    /// can't be converted.
    fn shading(&mut self, o: &Object) -> Option<Object> {
        let doc = self.doc;
        let (dict, stream) = match o {
            Object::Dict(d) => (d, None),
            Object::Stream(s) => (&s.dict, Some(s)),
            _ => return None,
        };
        let kind = doc
            .resolve(dict.get(b"ShadingType")?)
            .ok()
            .and_then(number)? as i64;
        let cs = ColourSpace::resolve(doc, dict.get(b"ColorSpace")?, None);
        if is_gray(&cs) || is_kept(&cs) {
            return None;
        }
        let mut nd = dict.clone();
        nd.insert(Name::from("ColorSpace"), name("DeviceGray"));
        if dict.get(b"Background").is_some() {
            match nums(doc, dict.get(b"Background"))
                .filter(|b| b.len() == cs.components())
                .and_then(|b| gray_of(&cs, &b))
            {
                Some(g) => {
                    nd.insert(Name::from("Background"), Object::Array(vec![level(g)]));
                }
                None => {
                    nd.remove(b"Background");
                }
            }
        }
        let data = match dict.get(b"Function") {
            Some(f) if !matches!(f, Object::Null) => {
                let inputs = if kind == 1 { 2 } else { 1 };
                let nf = self.function(f, &cs, inputs)?;
                nd.insert(Name::from("Function"), nf);
                match stream {
                    Some(s) => Some(decode(doc, s)?),
                    None => None,
                }
            }
            _ => {
                let s = stream.filter(|_| (4..=7).contains(&kind))?;
                let (bytes, dec) = mesh(doc, s, dict, kind, &cs)?;
                nd.insert(Name::from("Decode"), Object::Array(dec));
                Some(bytes)
            }
        };
        Some(match data {
            Some(bytes) => {
                for k in [&b"Filter"[..], b"DecodeParms", b"DL", b"Length"] {
                    nd.remove(k);
                }
                Object::Stream(Box::new(Stream {
                    dict: nd,
                    data: StreamData::Owned {
                        bytes,
                        encoded: false,
                    },
                }))
            }
            None => Object::Dict(nd),
        })
    }

    /// A shading's function as a function of gray.
    fn function(&mut self, f: &Object, cs: &ColourSpace, inputs: usize) -> Option<Object> {
        if let Some(w) = linear(cs)
            && let Some(o) = self.linear_fn(f, w, 0)
        {
            return Some(o);
        }
        let parsed = Function::parse(self.doc, f)?;
        if parsed.domain().len() != inputs {
            return None;
        }
        match inputs {
            1 => sample1(&parsed, cs),
            2 => self.sample2(f, &parsed, cs),
            _ => None,
        }
    }

    /// Exponential functions, and stitching of them, of RGB: luma of their
    /// colours, exactly.
    fn linear_fn(&self, f: &Object, w: [f64; 3], depth: usize) -> Option<Object> {
        let doc = self.doc;
        if depth > 8 {
            return None;
        }
        let Object::Dict(d) = doc.resolve(f).ok()? else {
            return None;
        };
        let ftype = doc.resolve(d.get(b"FunctionType")?).ok().and_then(number)? as i64;
        match ftype {
            2 => {
                let c0 = nums(doc, d.get(b"C0")).unwrap_or_else(|| vec![0.0]);
                let c1 = nums(doc, d.get(b"C1")).unwrap_or_else(|| vec![1.0]);
                let dot = |c: &[f64]| -> Option<f64> {
                    if c.len() != 3 || c.iter().any(|v| !(0.0..=1.0).contains(v)) {
                        return None;
                    }
                    Some(c.iter().zip(w).map(|(a, b)| a * b).sum())
                };
                let (g0, g1) = (dot(&c0)?, dot(&c1)?);
                let mut nd = Dict::new();
                nd.insert(Name::from("FunctionType"), Object::Integer(2));
                nd.insert(
                    Name::from("Domain"),
                    doc.resolve(d.get(b"Domain")?).ok()?.clone(),
                );
                nd.insert(Name::from("C0"), Object::Array(vec![level(g0)]));
                nd.insert(Name::from("C1"), Object::Array(vec![level(g1)]));
                nd.insert(Name::from("N"), doc.resolve(d.get(b"N")?).ok()?.clone());
                Some(Object::Dict(nd))
            }
            3 => {
                let Object::Array(fs) = doc.resolve(d.get(b"Functions")?).ok()? else {
                    return None;
                };
                let fs: Option<Vec<Object>> = fs
                    .iter()
                    .map(|f| self.linear_fn(f, w, depth.saturating_add(1)))
                    .collect();
                let mut nd = d.clone();
                nd.insert(Name::from("Functions"), Object::Array(fs?));
                nd.remove(b"Range");
                Some(Object::Dict(nd))
            }
            _ => None,
        }
    }

    /// A function of two inputs sampled into a gray grid, replacing it in
    /// place when only one shading uses it.
    fn sample2(&mut self, f: &Object, parsed: &Function, cs: &ColourSpace) -> Option<Object> {
        let id = f.as_ref_id()?;
        if self.refs.get(&id).copied() != Some(1) {
            return None;
        }
        let [(x0, x1), (y0, y1)] = [*parsed.domain().first()?, *parsed.domain().get(1)?];
        let mut data = Vec::with_capacity(GRID.saturating_mul(GRID));
        let mut buf = Vec::new();
        let last = (GRID.saturating_sub(1)) as f64;
        for j in 0..GRID {
            for i in 0..GRID {
                let x = x0 + (x1 - x0) * i as f64 / last;
                let y = y0 + (y1 - y0) * j as f64 / last;
                parsed.eval(&[x, y], &mut buf);
                buf.resize(cs.components(), 0.0);
                let g = gray_of(cs, &buf)?;
                data.push((unit(g) * 255.0).round() as u8);
            }
        }
        let mut d = Dict::new();
        d.insert(Name::from("FunctionType"), Object::Integer(0));
        d.insert(
            Name::from("Domain"),
            Object::Array(vec![real(x0), real(x1), real(y0), real(y1)]),
        );
        d.insert(
            Name::from("Range"),
            Object::Array(vec![Object::Integer(0), Object::Integer(1)]),
        );
        let n = Object::Integer(GRID as i64);
        d.insert(Name::from("Size"), Object::Array(vec![n.clone(), n]));
        d.insert(Name::from("BitsPerSample"), Object::Integer(8));
        self.plan.objects.insert(
            id,
            Object::Stream(Box::new(Stream {
                dict: d,
                data: StreamData::Owned {
                    bytes: data,
                    encoded: false,
                },
            })),
        );
        Some(Object::Ref(id))
    }
}

/// A colour array (`/C`, `/IC`, `/BC`, `/BG`) of 3 or 4 components turned
/// to one gray component.
fn colour_array(doc: &Document, o: &Object) -> Option<Object> {
    let v = nums(doc, Some(o))?;
    let g = by_count(&v)?;
    Some(Object::Array(vec![level(g)]))
}

/// The references in `o`, through direct objects.
fn collect(o: &Object, out: &mut Vec<ObjId>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    match o {
        Object::Ref(id) => out.push(*id),
        Object::Array(a) => a
            .iter()
            .for_each(|v| collect(v, out, depth.saturating_add(1))),
        Object::Dict(d) => d
            .iter()
            .for_each(|(_, v)| collect(v, out, depth.saturating_add(1))),
        Object::Stream(s) => s
            .dict
            .iter()
            .for_each(|(_, v)| collect(v, out, depth.saturating_add(1))),
        _ => {}
    }
}

/// A one-input function sampled into stitched linear segments of gray,
/// within [`SEGMENT_TOLERANCE`]. Each stitched part of the input is
/// sampled on its own, so a jump at a bound stays a jump.
fn sample1(f: &Function, cs: &ColourSpace) -> Option<Object> {
    let (d0, d1) = *f.domain().first()?;
    if d0 >= d1 || !d0.is_finite() || !d1.is_finite() {
        return None;
    }
    let mut cuts = vec![d0];
    for b in f.bounds() {
        if *b > d0 && *b < d1 && cuts.last().is_some_and(|l| b > l) {
            cuts.push(*b);
        }
    }
    cuts.push(d1);
    let mut buf = Vec::new();
    let mut gray = |t: f64| -> Option<f64> {
        f.eval(&[t], &mut buf);
        buf.resize(cs.components(), 0.0);
        gray_of(cs, &buf).map(unit)
    };
    // (t0, g0, t1, g1)
    let mut segs: Vec<(f64, f64, f64, f64)> = Vec::new();
    let parts = cuts.len().saturating_sub(1);
    for (k, w) in cuts.windows(2).enumerate() {
        let [lo, hi] = [*w.first()?, *w.get(1)?];
        let last_part = k.saturating_add(1) == parts;
        let mut pts: Vec<(f64, f64)> = Vec::with_capacity(SAMPLES.saturating_add(1));
        for i in 0..=SAMPLES {
            let t = lo + (hi - lo) * i as f64 / SAMPLES as f64;
            // The left limit at an inner bound: the next part starts there.
            let at = if i == SAMPLES && !last_part {
                hi - (hi - lo) * 1e-9
            } else {
                t
            };
            let t = if i == SAMPLES { hi } else { t };
            pts.push((t, gray(at)?));
        }
        simplify(&pts, &mut segs);
    }
    if segs.len() > 4096 {
        return None;
    }
    let seg = |s: &(f64, f64, f64, f64), domain: Object| {
        let mut d = Dict::new();
        d.insert(Name::from("FunctionType"), Object::Integer(2));
        d.insert(Name::from("Domain"), domain);
        d.insert(Name::from("C0"), Object::Array(vec![level(s.1)]));
        d.insert(Name::from("C1"), Object::Array(vec![level(s.3)]));
        d.insert(Name::from("N"), Object::Integer(1));
        Object::Dict(d)
    };
    let domain = Object::Array(vec![real(d0), real(d1)]);
    if let [one] = segs.as_slice() {
        return Some(seg(one, domain));
    }
    let unit_domain = || Object::Array(vec![Object::Integer(0), Object::Integer(1)]);
    let mut d = Dict::new();
    d.insert(Name::from("FunctionType"), Object::Integer(3));
    d.insert(Name::from("Domain"), domain);
    d.insert(
        Name::from("Functions"),
        Object::Array(segs.iter().map(|s| seg(s, unit_domain())).collect()),
    );
    d.insert(
        Name::from("Bounds"),
        Object::Array(segs.iter().skip(1).map(|s| real(s.0)).collect()),
    );
    let mut enc = Vec::with_capacity(segs.len().saturating_mul(2));
    for _ in &segs {
        enc.push(Object::Integer(0));
        enc.push(Object::Integer(1));
    }
    d.insert(Name::from("Encode"), Object::Array(enc));
    Some(Object::Dict(d))
}

/// Greedy piecewise-linear fit of `pts` within [`SEGMENT_TOLERANCE`].
fn simplify(pts: &[(f64, f64)], segs: &mut Vec<(f64, f64, f64, f64)>) {
    let fits = |a: usize, c: usize| -> bool {
        let (Some(&(ta, ga)), Some(&(tc, gc))) = (pts.get(a), pts.get(c)) else {
            return false;
        };
        let span = tc - ta;
        pts.get(a.saturating_add(1)..c).is_some_and(|mid| {
            mid.iter().all(|&(t, g)| {
                let p = if span > 0.0 { (t - ta) / span } else { 0.0 };
                (g - (ga + (gc - ga) * p)).abs() <= SEGMENT_TOLERANCE
            })
        })
    };
    let n = pts.len();
    let mut a = 0usize;
    while a.saturating_add(1) < n {
        let mut b = a.saturating_add(1);
        while b.saturating_add(1) < n && fits(a, b.saturating_add(1)) {
            b = b.saturating_add(1);
        }
        if let (Some(&(ta, ga)), Some(&(tb, gb))) = (pts.get(a), pts.get(b)) {
            segs.push((ta, ga, tb, gb));
        }
        a = b;
    }
}

// ---- mesh shadings -----------------------------------------------------

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl BitReader<'_> {
    fn read(&mut self, bits: u32) -> Option<u32> {
        if self.bit.saturating_add(bits as usize) > self.data.len().saturating_mul(8) {
            return None;
        }
        let mut v: u64 = 0;
        for _ in 0..bits {
            let byte = self.data.get(self.bit / 8).copied()?;
            v = (v << 1) | u64::from((byte >> (7usize.saturating_sub(self.bit % 8))) & 1);
            self.bit = self.bit.saturating_add(1);
        }
        u32::try_from(v).ok()
    }

    fn align(&mut self) {
        self.bit = self.bit.div_ceil(8).saturating_mul(8);
    }
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    bit: usize,
}

impl BitWriter {
    fn write(&mut self, v: u32, bits: u32) {
        for k in (0..bits).rev() {
            if self.bit.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (v >> k) & 1 == 1
                && let Some(b) = self.bytes.last_mut()
            {
                *b |= 1 << (7usize.saturating_sub(self.bit % 8));
            }
            self.bit = self.bit.saturating_add(1);
        }
    }

    fn align(&mut self) {
        self.bit = self.bytes.len().saturating_mul(8);
    }
}

/// A mesh shading's vertex data with gray colours, read as the renderer
/// reads it, and its new `/Decode`.
fn mesh(
    doc: &Document,
    s: &Stream,
    dict: &Dict,
    kind: i64,
    cs: &ColourSpace,
) -> Option<(Vec<u8>, Vec<Object>)> {
    let data = decode(doc, s)?;
    let int = |k: &[u8]| {
        dict.get(k)
            .and_then(|o| doc.resolve(o).ok())
            .and_then(number)
            .map(|v| v as i64)
    };
    let bpcoord = int(b"BitsPerCoordinate")?;
    let bpcomp = int(b"BitsPerComponent")?;
    if !matches!(bpcoord, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32)
        || !matches!(bpcomp, 1 | 2 | 4 | 8 | 12 | 16)
    {
        return None;
    }
    let (bpcoord, bpcomp) = (bpcoord as u32, bpcomp as u32);
    let n = cs.components();
    if n == 0 || n > 32 {
        return None;
    }
    let decode = nums(doc, dict.get(b"Decode"))?;
    if decode.len() < n.saturating_mul(2).saturating_add(4) || decode.iter().any(|v| !v.is_finite())
    {
        return None;
    }
    let maxc = (2f64).powi(bpcomp as i32) - 1.0;
    let mut r = BitReader {
        data: &data,
        bit: 0,
    };
    let mut w = BitWriter::default();
    let mut vals = vec![0.0; n];
    let mut colour = |r: &mut BitReader<'_>| -> Option<u32> {
        for (i, v) in vals.iter_mut().enumerate() {
            let lo = decode.get(i.saturating_mul(2).saturating_add(4)).copied()?;
            let hi = decode.get(i.saturating_mul(2).saturating_add(5)).copied()?;
            *v = lo + f64::from(r.read(bpcomp)?) * (hi - lo) / maxc;
        }
        let g = gray_of(cs, &vals)?;
        Some((unit(g) * maxc).round() as u32)
    };
    match kind {
        4 | 5 => {
            let bpf = if kind == 4 {
                let b = int(b"BitsPerFlag")?;
                if !matches!(b, 2 | 4 | 8) {
                    return None;
                }
                Some(b as u32)
            } else {
                let per_row = int(b"VerticesPerRow")?;
                if per_row < 2 {
                    return None;
                }
                None
            };
            loop {
                let flag = match bpf {
                    Some(b) => match r.read(b) {
                        Some(f) => Some((f, b)),
                        None => break,
                    },
                    None => None,
                };
                let (Some(x), Some(y)) = (r.read(bpcoord), r.read(bpcoord)) else {
                    break;
                };
                let Some(c) = colour(&mut r) else { break };
                if let Some((f, b)) = flag {
                    w.write(f, b);
                }
                w.write(x, bpcoord);
                w.write(y, bpcoord);
                w.write(c, bpcomp);
                r.align();
                w.align();
            }
        }
        6 | 7 => {
            let bpf = int(b"BitsPerFlag")?;
            if !matches!(bpf, 2 | 4 | 8) {
                return None;
            }
            let bpf = bpf as u32;
            let mut first = true;
            let mut coords = Vec::new();
            let mut cols = Vec::new();
            while let Some(flag) = r.read(bpf) {
                if flag > 3 || (flag != 0 && first) {
                    break;
                }
                let pts: usize = match (flag == 0, kind == 7) {
                    (true, true) => 16,
                    (true, false) => 12,
                    (false, true) => 12,
                    (false, false) => 8,
                };
                let ncol = if flag == 0 { 4 } else { 2 };
                coords.clear();
                cols.clear();
                for _ in 0..pts.saturating_mul(2) {
                    match r.read(bpcoord) {
                        Some(v) => coords.push(v),
                        None => break,
                    }
                }
                for _ in 0..ncol {
                    match colour(&mut r) {
                        Some(c) => cols.push(c),
                        None => break,
                    }
                }
                if coords.len() != pts.saturating_mul(2) || cols.len() != ncol {
                    break;
                }
                w.write(flag, bpf);
                for v in &coords {
                    w.write(*v, bpcoord);
                }
                for c in &cols {
                    w.write(*c, bpcomp);
                }
                first = false;
            }
        }
        _ => return None,
    }
    if w.bytes.is_empty() {
        return None;
    }
    let mut dec: Vec<Object> = decode.iter().take(4).map(|v| real(*v)).collect();
    dec.push(Object::Integer(0));
    dec.push(Object::Integer(1));
    Some((w.bytes, dec))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(src: &str) -> Vec<Op> {
        content::parse(src.as_bytes())
    }

    fn run(src: &str) -> String {
        let doc = Document::empty(crate::document::OpenOptions::default());
        let mut o = ops(src);
        recolor_ops(&doc, &mut o, &mut State::page(), None);
        String::from_utf8_lossy(&content::write(&o))
            .trim()
            .replace('\n', " ")
    }

    #[test]
    fn device_operators_become_gray() {
        assert_eq!(run("1 0 0 rg 0 0 1 RG"), "0.299 g 0.114 G");
        // K = 1 is black: the renderer's CMYK black, compensated.
        assert_eq!(run("0 0 0 1 k 0 0 0 0 K"), "0 g 1 G");
        assert_eq!(run("0.5 g 0.25 G"), "0.5 g 0.25 G");
    }

    #[test]
    fn named_device_spaces_become_device_gray() {
        assert_eq!(
            run("/DeviceRGB cs 0 1 0 sc /DeviceCMYK CS 0 0 0 1 SC"),
            "/DeviceGray cs 0.587 g /DeviceGray CS 0 G"
        );
        // A pattern space is left alone, and its scn too.
        assert_eq!(run("/Pattern cs /P0 scn"), "/Pattern cs /P0 scn");
    }

    #[test]
    fn spaces_follow_q_and_q() {
        // After Q, the fill space is DeviceRGB again (converted) and sc
        // with three operands converts.
        assert_eq!(
            run("/DeviceRGB cs q /DeviceGray cs 0.5 sc Q 1 1 1 sc"),
            "/DeviceGray cs q /DeviceGray cs 0.5 sc Q 1 g"
        );
    }

    #[test]
    fn inherited_space_reads_operands_by_count() {
        let doc = Document::empty(crate::document::OpenOptions::default());
        let mut o = ops("1 1 1 sc 0.5 SC 0 0 0 1 scn");
        recolor_ops(&doc, &mut o, &mut State::inherited(), None);
        assert_eq!(
            String::from_utf8_lossy(&content::write(&o))
                .trim()
                .replace('\n', " "),
            "1 g 0.5 SC 0 g"
        );
    }

    #[test]
    fn da_strings() {
        let doc = Document::empty(crate::document::OpenOptions::default());
        assert_eq!(
            recolor_da(&doc, b"/Helv 12 Tf 1 0 0 rg").as_deref(),
            Some(&b"/Helv 12 Tf\n0.299 g"[..])
        );
        assert_eq!(recolor_da(&doc, b"/Helv 0 Tf 0 g"), None);
    }

    #[test]
    fn segments_fit_within_tolerance() {
        let pts: Vec<(f64, f64)> = (0..=10)
            .map(|i| (i as f64 / 10.0, i as f64 / 10.0))
            .collect();
        let mut segs = Vec::new();
        simplify(&pts, &mut segs);
        assert_eq!(segs.len(), 1);
        let pts: Vec<(f64, f64)> = (0..=10)
            .map(|i| (i as f64 / 10.0, if i < 5 { 0.0 } else { 1.0 }))
            .collect();
        segs.clear();
        simplify(&pts, &mut segs);
        assert_eq!(segs.len(), 3);
    }

    #[test]
    fn mesh_bits_round_trip() {
        let mut w = BitWriter::default();
        w.write(0b101, 3);
        w.write(0xff, 8);
        w.align();
        w.write(1, 1);
        let mut r = BitReader {
            data: &w.bytes,
            bit: 0,
        };
        assert_eq!(r.read(3), Some(0b101));
        assert_eq!(r.read(8), Some(0xff));
        r.align();
        assert_eq!(r.read(1), Some(1));
    }
}
