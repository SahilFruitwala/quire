//! The content interpreter for drawing (#113, D62): runs a page's
//! operations against a [`Device`].
//!
//! Handled: graphics state (`q Q cm w J j M d gs`), path construction and
//! painting, clipping, colour operators and spaces, constant alpha from
//! ExtGStates, and form XObjects (cycle-guarded, at most
//! [`MAX_FORM_DEPTH`] deep, clipped to `/BBox`), and text (#115): text
//! state and positioning, every render mode (clipping ones add the glyphs
//! to the clip at `ET`), embedded fonts through [`RenderFont`] and Type 3
//! glyph procedures, and images (#117): image XObjects and inline images,
//! stencil masks painted in the fill colour, decoded at the size they're
//! drawn ([`super::image`]). Shadings and patterns are skipped for now.
//!
//! Lenient (D10, D14): bad operands skip the operator; a content stream
//! that can't be decoded ends the page there, as viewers do.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::colour::ColourSpace;
use super::fonts::{FontSet, RenderFont};
use super::image::{self, Data, Raster};
use super::path::Path;
use super::raster::FillRule;
use super::stroke::{Cap, Join, StrokeStyle};
use super::{Device, Paint};
use crate::content::{InlineImage, MAX_FORM_DEPTH, Matrix, Op, concat, matrix_of, number, parse};
use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, ObjId, Object};
use crate::pagetree::Page;

/// Saved graphics states beyond this are not kept (their `Q` is ignored).
const MAX_STATE_DEPTH: usize = 256;
/// Most bytes of decoded images kept for reuse on a page.
const MAX_IMAGE_CACHE: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
struct GState {
    ctm: Matrix,
    fill_cs: Rc<ColourSpace>,
    fill: Vec<f64>,
    stroke_cs: Rc<ColourSpace>,
    stroke: Vec<f64>,
    fill_alpha: f64,
    stroke_alpha: f64,
    style: StrokeStyle,
    /// Device clips pushed at this save level.
    clips: usize,
    font: Option<Rc<RenderFont>>,
    font_size: f64,
    char_spacing: f64,
    word_spacing: f64,
    /// `Tz` as a fraction.
    h_scale: f64,
    leading: f64,
    render_mode: i64,
    rise: f64,
    /// Inside a `d1` Type 3 glyph: colour operators are ignored.
    uncoloured: bool,
}

/// Text objects' matrices and the clip their glyphs build.
#[derive(Debug, Clone, Default)]
struct TextRun {
    tm: Matrix,
    tlm: Matrix,
    /// Glyph outlines in page space, for clipping render modes.
    clip: Path,
    /// A clipping render mode showed text in this object: `ET` clips,
    /// even to nothing when no glyph could be drawn.
    clipping: bool,
}

impl GState {
    fn new(ctm: Matrix) -> GState {
        let gray = Rc::new(ColourSpace::Gray);
        GState {
            ctm,
            fill_cs: Rc::clone(&gray),
            fill: vec![0.0],
            stroke_cs: gray,
            stroke: vec![0.0],
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            style: StrokeStyle::default(),
            clips: 0,
            font: None,
            font_size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            h_scale: 1.0,
            leading: 0.0,
            render_mode: 0,
            rise: 0.0,
            uncoloured: false,
        }
    }

    fn paint(&self, stroke: bool) -> Option<Paint> {
        let (cs, c, alpha) = if stroke {
            (&self.stroke_cs, &self.stroke, self.stroke_alpha)
        } else {
            (&self.fill_cs, &self.fill, self.fill_alpha)
        };
        Some(Paint {
            colour: cs.to_device(c)?,
            alpha,
        })
    }
}

/// Run page `page`'s content against `dev`.
pub(crate) fn run_page(
    doc: &Document,
    page: &Page,
    dev: &mut dyn Device,
    sub_fonts: &FontSet,
) -> Result<()> {
    let ops = parse(&page_content(doc, page));
    let res = dict_of(doc, page.dict.get(b"Resources"));
    let mut it = Interp {
        doc,
        dev,
        active: HashSet::new(),
        fonts: HashMap::new(),
        sub_fonts,
        images: HashMap::new(),
        image_bytes: 0,
    };
    it.run(&ops, res, GState::new(crate::content::IDENTITY), 0)
}

/// The page's content streams, decoded and joined, up to the first one
/// that can't be decoded.
fn page_content(doc: &Document, page: &Page) -> Vec<u8> {
    let streams: Vec<Object> = match page.dict.get(b"Contents").map(|c| doc.resolve(c)) {
        Some(Ok(Object::Array(a))) => a.clone(),
        Some(Ok(o @ Object::Stream(_))) => vec![o.clone()],
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for s in &streams {
        let Ok(Object::Stream(st)) = doc.resolve(s) else {
            continue;
        };
        match doc.decoded(st) {
            Ok(bytes) => {
                out.extend_from_slice(&bytes);
                out.push(b'\n');
            }
            Err(_) => break,
        }
    }
    out
}

fn dict_of<'a>(doc: &'a Document, o: Option<&'a Object>) -> Option<&'a Dict> {
    match doc.resolve(o?).ok()? {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

struct Interp<'a> {
    doc: &'a Document,
    dev: &'a mut dyn Device,
    /// Forms and glyph procedures being run, for cycle detection.
    active: HashSet<ObjId>,
    /// Fonts loaded by object.
    fonts: HashMap<ObjId, Rc<RenderFont>>,
    /// Substitutes for fonts that aren't embedded (#116).
    sub_fonts: &'a FontSet,
    /// Decoded image XObjects, by object and drawn size in pixels.
    images: HashMap<(ObjId, u64, u64), Rc<Raster>>,
    /// Bytes held by `images`.
    image_bytes: usize,
}

impl Interp<'_> {
    fn run(&mut self, ops: &[Op], res: Option<&Dict>, start: GState, depth: usize) -> Result<()> {
        let mut gs = start;
        let mut stack: Vec<GState> = Vec::new();
        let mut overflow = 0usize;
        let mut path = Path::default();
        let mut cur = (0.0, 0.0);
        let mut start_pt = (0.0, 0.0);
        let mut clip: Option<FillRule> = None;
        let mut text = TextRun {
            tm: crate::content::IDENTITY,
            tlm: crate::content::IDENTITY,
            clip: Path::default(),
            clipping: false,
        };
        let result = self.run_ops(
            ops,
            res,
            depth,
            &mut gs,
            &mut stack,
            &mut overflow,
            &mut path,
            &mut cur,
            &mut start_pt,
            &mut clip,
            &mut text,
        );
        // Undo clips left by unbalanced `q`.
        for _ in 0..gs.clips {
            self.dev.pop_clip();
        }
        for s in &stack {
            for _ in 0..s.clips {
                self.dev.pop_clip();
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn run_ops(
        &mut self,
        ops: &[Op],
        res: Option<&Dict>,
        depth: usize,
        gs: &mut GState,
        stack: &mut Vec<GState>,
        overflow: &mut usize,
        path: &mut Path,
        cur: &mut (f64, f64),
        start_pt: &mut (f64, f64),
        clip: &mut Option<FillRule>,
        text: &mut TextRun,
    ) -> Result<()> {
        for op in ops {
            let n = |i: usize| op.num(i);
            let operands = op.operands();
            if gs.uncoloured
                && matches!(
                    op.operator(),
                    b"CS"
                        | b"cs"
                        | b"SC"
                        | b"SCN"
                        | b"sc"
                        | b"scn"
                        | b"G"
                        | b"g"
                        | b"RG"
                        | b"rg"
                        | b"K"
                        | b"k"
                )
            {
                continue;
            }
            let nums = || -> Vec<f64> { operands.iter().filter_map(number).collect() };
            match op.operator() {
                b"q" => {
                    if stack.len() < MAX_STATE_DEPTH {
                        stack.push(gs.clone());
                        gs.clips = 0;
                    } else {
                        *overflow = overflow.saturating_add(1);
                    }
                }
                b"Q" => {
                    if *overflow > 0 {
                        *overflow = overflow.saturating_sub(1);
                    } else if let Some(prev) = stack.pop() {
                        for _ in 0..gs.clips {
                            self.dev.pop_clip();
                        }
                        *gs = prev;
                    }
                }
                b"cm" => {
                    if let [a, b, c, d, e, f] = nums().as_slice() {
                        gs.ctm = concat(&[*a, *b, *c, *d, *e, *f], &gs.ctm);
                    }
                }
                b"w" => {
                    if let Some(v) = n(0) {
                        gs.style.width = v.abs();
                    }
                }
                b"J" => {
                    if let Some(v) = n(0) {
                        gs.style.cap = Cap::from_pdf(v as i64);
                    }
                }
                b"j" => {
                    if let Some(v) = n(0) {
                        gs.style.join = Join::from_pdf(v as i64);
                    }
                }
                b"M" => {
                    if let Some(v) = n(0) {
                        gs.style.miter_limit = v.max(1.0);
                    }
                }
                b"d" => {
                    if let (Some(Object::Array(a)), Some(p)) = (operands.first(), n(1)) {
                        gs.style.dash = a.iter().filter_map(number).collect();
                        gs.style.phase = p;
                    }
                }
                b"gs" => {
                    if let Some(Object::Name(name)) = operands.first() {
                        let ext = res
                            .and_then(|r| dict_of(self.doc, r.get(b"ExtGState")))
                            .and_then(|e| dict_of(self.doc, e.get(name.as_bytes())));
                        if let Some(ext) = ext {
                            self.ext_gstate(gs, ext);
                        }
                    }
                }
                // Path construction.
                b"m" => {
                    if let (Some(x), Some(y)) = (n(0), n(1)) {
                        path.move_to((x, y));
                        *cur = (x, y);
                        *start_pt = (x, y);
                    }
                }
                b"l" => {
                    if let (Some(x), Some(y)) = (n(0), n(1)) {
                        path.line_to((x, y));
                        *cur = (x, y);
                    }
                }
                b"c" => {
                    if let [a, b, c, d, e, f] = nums().as_slice() {
                        path.curve_to((*a, *b), (*c, *d), (*e, *f));
                        *cur = (*e, *f);
                    }
                }
                b"v" => {
                    if let [c, d, e, f] = nums().as_slice() {
                        path.curve_to(*cur, (*c, *d), (*e, *f));
                        *cur = (*e, *f);
                    }
                }
                b"y" => {
                    if let [a, b, e, f] = nums().as_slice() {
                        path.curve_to((*a, *b), (*e, *f), (*e, *f));
                        *cur = (*e, *f);
                    }
                }
                b"h" => {
                    path.close();
                    *cur = *start_pt;
                }
                b"re" => {
                    if let [x, y, w, h] = nums().as_slice() {
                        path.rect(*x, *y, *w, *h);
                        *cur = (*x, *y);
                        *start_pt = (*x, *y);
                    }
                }
                b"W" => *clip = Some(FillRule::NonZero),
                b"W*" => *clip = Some(FillRule::EvenOdd),
                // Painting.
                op @ (b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n") => {
                    if matches!(op, b"s" | b"b" | b"b*") {
                        path.close();
                    }
                    let fill = match op {
                        b"f" | b"F" | b"B" | b"b" => Some(FillRule::NonZero),
                        b"f*" | b"B*" | b"b*" => Some(FillRule::EvenOdd),
                        _ => None,
                    };
                    let stroke = matches!(op, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
                    if !path.is_empty() {
                        if let (Some(rule), Some(p)) = (fill, gs.paint(false)) {
                            self.dev.fill_path(path, rule, &gs.ctm, &p)?;
                        }
                        if let (true, Some(p)) = (stroke, gs.paint(true)) {
                            self.dev.stroke_path(path, &gs.style, &gs.ctm, &p)?;
                        }
                    }
                    // The clip changes after painting (§8.5.4).
                    if let Some(rule) = clip.take() {
                        self.dev.clip_path(path, rule, &gs.ctm)?;
                        gs.clips = gs.clips.saturating_add(1);
                    }
                    *path = Path::default();
                }
                // Colour.
                b"CS" | b"cs" => {
                    if let Some(o) = operands.first() {
                        let cs = Rc::new(ColourSpace::resolve(self.doc, o, res));
                        let init = cs.initial();
                        if op.operator() == b"CS" {
                            gs.stroke_cs = cs;
                            gs.stroke = init;
                        } else {
                            gs.fill_cs = cs;
                            gs.fill = init;
                        }
                    }
                }
                b"SC" | b"SCN" => gs.stroke = nums(),
                b"sc" | b"scn" => gs.fill = nums(),
                b"G" | b"RG" | b"K" | b"g" | b"rg" | b"k" => {
                    let v = nums();
                    let want = match op.operator() {
                        b"G" | b"g" => 1,
                        b"RG" | b"rg" => 3,
                        _ => 4,
                    };
                    if v.len() >= want {
                        let v = v
                            .get(v.len().saturating_sub(want)..)
                            .unwrap_or(&[])
                            .to_vec();
                        let cs = Rc::new(ColourSpace::by_components(want));
                        if op.operator().iter().all(u8::is_ascii_uppercase) {
                            gs.stroke_cs = cs;
                            gs.stroke = v;
                        } else {
                            gs.fill_cs = cs;
                            gs.fill = v;
                        }
                    }
                }
                b"BT" | b"ET" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Tf" | b"Tr" | b"Ts" | b"Td"
                | b"TD" | b"Tm" | b"T*" | b"Tj" | b"TJ" | b"'" | b"\"" => {
                    self.text_op(op, res, depth, gs, text)?;
                }
                b"Do" => {
                    if let Some(Object::Name(name)) = operands.first() {
                        let xo = res
                            .and_then(|r| dict_of(self.doc, r.get(b"XObject")))
                            .and_then(|x| x.get(name.as_bytes()))
                            .cloned();
                        if let Some(xo) = xo {
                            self.xobject(&xo, res, gs, depth)?;
                        }
                    }
                }
                b"BI" => {
                    if let Op::InlineImage(ii) = op {
                        self.inline_image(ii, res, gs)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Text operators (§9.3, §9.4).
    fn text_op(
        &mut self,
        op: &Op,
        res: Option<&Dict>,
        depth: usize,
        gs: &mut GState,
        text: &mut TextRun,
    ) -> Result<()> {
        let n = |i: usize| op.num(i);
        let operands = op.operands();
        let nums: Vec<f64> = operands.iter().filter_map(number).collect();
        let translate = |t: &mut TextRun, x: f64, y: f64| {
            t.tlm = concat(&[1.0, 0.0, 0.0, 1.0, x, y], &t.tlm);
            t.tm = t.tlm;
        };
        match op.operator() {
            b"BT" => {
                text.tm = crate::content::IDENTITY;
                text.tlm = crate::content::IDENTITY;
                text.clip = Path::default();
                text.clipping = false;
            }
            b"ET" => {
                // Clipping render modes add their glyphs to the clip now.
                if std::mem::take(&mut text.clipping) {
                    let p = std::mem::take(&mut text.clip);
                    self.dev
                        .clip_path(&p, FillRule::NonZero, &crate::content::IDENTITY)?;
                    gs.clips = gs.clips.saturating_add(1);
                }
            }
            b"Tc" => gs.char_spacing = n(0).unwrap_or(gs.char_spacing),
            b"Tw" => gs.word_spacing = n(0).unwrap_or(gs.word_spacing),
            b"Tz" => gs.h_scale = n(0).map_or(gs.h_scale, |v| v / 100.0),
            b"TL" => gs.leading = n(0).unwrap_or(gs.leading),
            b"Ts" => gs.rise = n(0).unwrap_or(gs.rise),
            b"Tr" => gs.render_mode = n(0).map_or(gs.render_mode, |v| v as i64),
            b"Tf" => {
                if let (Some(Object::Name(name)), Some(size)) = (operands.first(), n(1)) {
                    gs.font_size = size;
                    gs.font = res
                        .and_then(|r| dict_of(self.doc, r.get(b"Font")))
                        .and_then(|f| f.get(name.as_bytes()))
                        .cloned()
                        .map(|o| self.font(&o));
                }
            }
            b"Td" => {
                if let [x, y] = nums.as_slice() {
                    translate(text, *x, *y);
                }
            }
            b"TD" => {
                if let [x, y] = nums.as_slice() {
                    gs.leading = -*y;
                    translate(text, *x, *y);
                }
            }
            b"Tm" => {
                if let [a, b, c, d, e, f] = nums.as_slice() {
                    text.tlm = [*a, *b, *c, *d, *e, *f];
                    text.tm = text.tlm;
                }
            }
            b"T*" => translate(text, 0.0, -gs.leading),
            b"Tj" => {
                if let Some(Object::String(st)) = operands.first() {
                    self.show(&st.bytes, res, depth, gs, text)?;
                }
            }
            b"'" => {
                translate(text, 0.0, -gs.leading);
                if let Some(Object::String(st)) = operands.first() {
                    self.show(&st.bytes, res, depth, gs, text)?;
                }
            }
            b"\"" => {
                if let (Some(aw), Some(ac), Some(Object::String(st))) =
                    (n(0), n(1), operands.get(2))
                {
                    gs.word_spacing = aw;
                    gs.char_spacing = ac;
                    translate(text, 0.0, -gs.leading);
                    self.show(&st.bytes, res, depth, gs, text)?;
                }
            }
            b"TJ" => {
                if let Some(Object::Array(items)) = operands.first() {
                    let vertical = gs.font.as_ref().is_some_and(|f| f.geom.vertical);
                    for it in items {
                        match it {
                            Object::String(st) => self.show(&st.bytes, res, depth, gs, text)?,
                            o => {
                                if let Some(v) = number(o) {
                                    let d = -v / 1000.0 * gs.font_size;
                                    let (x, y) = if vertical {
                                        (0.0, d)
                                    } else {
                                        (d * gs.h_scale, 0.0)
                                    };
                                    text.tm = concat(&[1.0, 0.0, 0.0, 1.0, x, y], &text.tm);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Load (or reuse) the font an object names.
    fn font(&mut self, o: &Object) -> Rc<RenderFont> {
        let id = o.as_ref_id();
        if let Some(f) = id.and_then(|id| self.fonts.get(&id)) {
            return Rc::clone(f);
        }
        let f = Rc::new(match dict_of(self.doc, Some(o)) {
            Some(d) => RenderFont::load(self.doc, d, self.sub_fonts),
            None => RenderFont::load(self.doc, &Dict::new(), self.sub_fonts),
        });
        if let Some(id) = id {
            self.fonts.insert(id, Rc::clone(&f));
        }
        f
    }

    /// Show a string: draw each glyph per the render mode and advance the
    /// text matrix (§9.4.4).
    fn show(
        &mut self,
        bytes: &[u8],
        res: Option<&Dict>,
        depth: usize,
        gs: &mut GState,
        text: &mut TextRun,
    ) -> Result<()> {
        let Some(font) = gs.font.clone() else {
            return Ok(());
        };
        let geom = &font.geom;
        let (size, th) = (gs.font_size, gs.h_scale);
        let mode = gs.render_mode;
        let (fill, stroke, clip) = (
            matches!(mode, 0 | 2 | 4 | 6),
            matches!(mode, 1 | 2 | 5 | 6),
            (4..=7).contains(&mode),
        );
        let draw = (fill || stroke || clip) && font.drawable() && size != 0.0;
        // Type 3 glyphs don't add to the clip yet; other fonts clip even
        // when their glyphs can't be drawn.
        if clip && !bytes.is_empty() && font.type3.is_none() {
            text.clipping = true;
        }
        for g in geom.glyphs(bytes) {
            if draw {
                let trm = concat(&[size * th, 0.0, 0.0, size, 0.0, gs.rise], &text.tm);
                let pre = if geom.vertical {
                    [1.0, 0.0, 0.0, 1.0, -g.origin.0, -g.origin.1]
                } else {
                    crate::content::IDENTITY
                };
                // Glyph space → user space.
                let gm = concat(&concat(&pre, &geom.matrix), &trm);
                if let Some(t3) = &font.type3 {
                    if fill || stroke {
                        self.type3_glyph(t3, g.code, &gm, res, depth, gs)?;
                    }
                } else if let Some(outline) = font.outline(g.code, g.len, g.width) {
                    let user = outline.transform(&gm);
                    if fill && let Some(p) = gs.paint(false) {
                        self.dev.fill_path(&user, FillRule::NonZero, &gs.ctm, &p)?;
                    }
                    if stroke && let Some(p) = gs.paint(true) {
                        self.dev.stroke_path(&user, &gs.style, &gs.ctm, &p)?;
                    }
                    if clip {
                        text.clip.segs.extend(user.transform(&gs.ctm).segs);
                    }
                }
            }
            let ws = if g.word_space { gs.word_spacing } else { 0.0 };
            let (tx, ty) = if geom.vertical {
                let (_, w1) = geom.to_text(0.0, g.vertical_advance);
                (0.0, w1 * size + gs.char_spacing + ws)
            } else {
                let (w0, _) = geom.to_text(g.width, 0.0);
                ((w0 * size + gs.char_spacing + ws) * th, 0.0)
            };
            text.tm = concat(&[1.0, 0.0, 0.0, 1.0, tx, ty], &text.tm);
        }
        Ok(())
    }

    /// Run a Type 3 glyph procedure with glyph space mapped by `gm`.
    fn type3_glyph(
        &mut self,
        t3: &super::fonts::Type3,
        code: u32,
        gm: &Matrix,
        res: Option<&Dict>,
        depth: usize,
        gs: &GState,
    ) -> Result<()> {
        if depth >= MAX_FORM_DEPTH {
            return Ok(());
        }
        let Some(name) = t3.names.get(code as usize).and_then(Option::as_deref) else {
            return Ok(());
        };
        let Some(proc_obj) = t3.char_procs.get(name.as_bytes()).cloned() else {
            return Ok(());
        };
        let id = proc_obj.as_ref_id();
        if id.is_some_and(|id| self.active.contains(&id)) {
            return Ok(());
        }
        let doc = self.doc;
        let Ok(Object::Stream(s)) = doc.resolve(&proc_obj) else {
            return Ok(());
        };
        let Ok(bytes) = doc.decoded(s) else {
            return Ok(());
        };
        let ops = parse(&bytes);
        let mut inner = gs.clone();
        inner.ctm = concat(gm, &gs.ctm);
        inner.clips = 0;
        inner.render_mode = 0;
        // `d1` glyphs take their colour from the text's fill colour.
        inner.uncoloured = ops
            .iter()
            .find(|o| !o.operator().is_empty())
            .is_some_and(|o| o.operator() == b"d1");
        let res_owned = t3.resources.clone();
        let res = res_owned.as_ref().or(res);
        if let Some(id) = id {
            self.active.insert(id);
        }
        let r = self.run(&ops, res, inner, depth.saturating_add(1));
        if let Some(id) = id {
            self.active.remove(&id);
        }
        r
    }

    fn ext_gstate(&self, gs: &mut GState, ext: &Dict) {
        let get = |k: &[u8]| ext.get(k).and_then(|o| self.doc.resolve(o).ok());
        if let Some(v) = get(b"LW").and_then(number) {
            gs.style.width = v.abs();
        }
        if let Some(v) = get(b"LC").and_then(number) {
            gs.style.cap = Cap::from_pdf(v as i64);
        }
        if let Some(v) = get(b"LJ").and_then(number) {
            gs.style.join = Join::from_pdf(v as i64);
        }
        if let Some(v) = get(b"ML").and_then(number) {
            gs.style.miter_limit = v.max(1.0);
        }
        if let Some(Object::Array(d)) = get(b"D")
            && let (Some(Object::Array(a)), Some(p)) = (d.first(), d.get(1).and_then(number))
        {
            gs.style.dash = a.iter().filter_map(number).collect();
            gs.style.phase = p;
        }
        if let Some(v) = get(b"CA").and_then(number) {
            gs.stroke_alpha = v.clamp(0.0, 1.0);
        }
        if let Some(v) = get(b"ca").and_then(number) {
            gs.fill_alpha = v.clamp(0.0, 1.0);
        }
    }

    /// Draw an XObject: a form or an image.
    fn xobject(
        &mut self,
        xo: &Object,
        parent: Option<&Dict>,
        gs: &GState,
        depth: usize,
    ) -> Result<()> {
        let doc = self.doc;
        let Ok(Object::Stream(s)) = doc.resolve(xo) else {
            return Ok(());
        };
        let subtype = s
            .dict
            .get(b"Subtype")
            .and_then(|o| doc.resolve(o).ok())
            .and_then(Object::as_name);
        match subtype {
            Some(b"Image") => {
                let fit = self.fit(gs);
                let key = xo.as_ref_id().map(|id| {
                    let (w, h) = fit.unwrap_or((0.0, 0.0));
                    (
                        id,
                        w.round().clamp(0.0, 1e15) as u64,
                        h.round().clamp(0.0, 1e15) as u64,
                    )
                });
                let raster = match key.and_then(|k| self.images.get(&k)) {
                    Some(r) => Some(Rc::clone(r)),
                    None => {
                        let r = self
                            .load_image(&s.dict, Data::Stream(s), parent, gs)
                            .map(Rc::new);
                        if let (Some(k), Some(r)) = (key, &r)
                            && r.bytes() <= MAX_IMAGE_CACHE
                        {
                            if self.image_bytes.saturating_add(r.bytes()) > MAX_IMAGE_CACHE {
                                self.images.clear();
                                self.image_bytes = 0;
                            }
                            self.image_bytes = self.image_bytes.saturating_add(r.bytes());
                            self.images.insert(k, Rc::clone(r));
                        }
                        r
                    }
                };
                match raster {
                    Some(r) => self.draw_image(&r, gs),
                    None => Ok(()),
                }
            }
            Some(b"Form") => self.form(xo, parent, gs, depth),
            _ => Ok(()),
        }
    }

    fn inline_image(&mut self, ii: &InlineImage, res: Option<&Dict>, gs: &GState) -> Result<()> {
        match self.load_image(&ii.dict, Data::Inline(&ii.data), res, gs) {
            Some(r) => self.draw_image(&Rc::new(r), gs),
            None => Ok(()),
        }
    }

    /// The device size, in pixels, of the unit square the CTM maps.
    fn fit(&self, gs: &GState) -> Option<(f64, f64)> {
        let m = concat(&gs.ctm, &self.dev.pixel_matrix()?);
        Some((m[0].hypot(m[1]), m[2].hypot(m[3])))
    }

    /// Decode an image within what the render limit leaves, freeing the
    /// cache first if that's what it takes.
    fn load_image(
        &mut self,
        dict: &Dict,
        data: Data<'_>,
        res: Option<&Dict>,
        gs: &GState,
    ) -> Option<Raster> {
        let fit = self.fit(gs);
        // A stencil mask in a pattern colour isn't drawn yet (#120); skip
        // decoding it.
        if gs.paint(false).is_none() && image::is_stencil(self.doc, dict, data) {
            return None;
        }
        let spare = self.dev.spare_bytes();
        let budget = spare.saturating_sub(self.image_bytes);
        if let Some(r) = image::load(self.doc, dict, data, res, fit, budget) {
            return Some(r);
        }
        if self.image_bytes == 0 {
            return None;
        }
        self.images.clear();
        self.image_bytes = 0;
        image::load(self.doc, dict, data, res, fit, spare)
    }

    fn draw_image(&mut self, r: &Raster, gs: &GState) -> Result<()> {
        if r.stencil {
            match gs.paint(false) {
                Some(p) => self.dev.fill_image_mask(r, &gs.ctm, &p),
                None => Ok(()),
            }
        } else {
            self.dev.fill_image(r, &gs.ctm, gs.fill_alpha)
        }
    }

    /// Run a form XObject.
    fn form(
        &mut self,
        xo: &Object,
        parent: Option<&Dict>,
        gs: &GState,
        depth: usize,
    ) -> Result<()> {
        if depth >= MAX_FORM_DEPTH {
            return Ok(());
        }
        let id = xo.as_ref_id();
        if id.is_some_and(|id| self.active.contains(&id)) {
            return Ok(());
        }
        let doc = self.doc;
        let Ok(Object::Stream(s)) = doc.resolve(xo) else {
            return Ok(());
        };
        let subtype = s
            .dict
            .get(b"Subtype")
            .and_then(|o| doc.resolve(o).ok())
            .and_then(Object::as_name);
        if subtype != Some(b"Form") {
            return Ok(());
        }
        let Ok(bytes) = doc.decoded(s) else {
            return Ok(());
        };
        let ops = parse(&bytes);
        let matrix = matrix_of(s.dict.get(b"Matrix").and_then(|o| doc.resolve(o).ok()));
        let mut inner = gs.clone();
        inner.ctm = concat(&matrix, &gs.ctm);
        inner.clips = 0;
        if let Some(b) =
            crate::content::Rect::from_array(s.dict.get(b"BBox").and_then(|o| doc.resolve(o).ok()))
        {
            let mut p = Path::default();
            p.rect(b.x0, b.y0, b.x1 - b.x0, b.y1 - b.y0);
            self.dev.clip_path(&p, FillRule::NonZero, &inner.ctm)?;
            inner.clips = 1;
        }
        let res = dict_of(doc, s.dict.get(b"Resources")).or(parent);
        if let Some(id) = id {
            self.active.insert(id);
        }
        let r = self.run(&ops, res, inner, depth.saturating_add(1));
        if let Some(id) = id {
            self.active.remove(&id);
        }
        r
    }
}
