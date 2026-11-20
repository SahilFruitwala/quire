//! The content interpreter for drawing (#113, D62): runs a page's
//! operations against a [`Device`].
//!
//! Handled: graphics state (`q Q cm w J j M d gs`), path construction and
//! painting, clipping, colour operators and spaces, constant alpha from
//! ExtGStates, and form XObjects (cycle-guarded, at most
//! [`MAX_FORM_DEPTH`] deep, clipped to `/BBox`). Text, images, inline
//! images, shadings and patterns are skipped for now.
//!
//! Lenient (D10, D14): bad operands skip the operator; a content stream
//! that can't be decoded ends the page there, as viewers do.

use std::collections::HashSet;
use std::rc::Rc;

use super::colour::ColourSpace;
use super::path::Path;
use super::raster::FillRule;
use super::stroke::{Cap, Join, StrokeStyle};
use super::{Device, Paint};
use crate::content::{MAX_FORM_DEPTH, Matrix, Op, concat, matrix_of, number, parse};
use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, ObjId, Object};
use crate::pagetree::Page;

/// Saved graphics states beyond this are not kept (their `Q` is ignored).
const MAX_STATE_DEPTH: usize = 256;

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
pub(crate) fn run_page(doc: &Document, page: &Page, dev: &mut dyn Device) -> Result<()> {
    let ops = parse(&page_content(doc, page));
    let res = dict_of(doc, page.dict.get(b"Resources"));
    let mut it = Interp {
        doc,
        dev,
        active: HashSet::new(),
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
    /// Forms being run, for cycle detection.
    active: HashSet<ObjId>,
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
    ) -> Result<()> {
        for op in ops {
            let n = |i: usize| op.num(i);
            let operands = op.operands();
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
                b"Do" => {
                    if let Some(Object::Name(name)) = operands.first() {
                        let xo = res
                            .and_then(|r| dict_of(self.doc, r.get(b"XObject")))
                            .and_then(|x| x.get(name.as_bytes()))
                            .cloned();
                        if let Some(xo) = xo {
                            self.form(&xo, res, gs, depth)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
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

    /// Run a form XObject (images and others are skipped for now).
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
