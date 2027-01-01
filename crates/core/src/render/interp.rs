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
//! drawn ([`super::image`]). Shadings (`sh`) and pattern fills and strokes
//! of paths and text (#120): shading patterns, and tiling patterns drawn
//! cell by cell or as a repeated tile.
//!
//! Lenient (D10, D14): bad operands skip the operator; a content stream
//! that can't be decoded ends the page there, as viewers do.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use super::colour::{ColourSpace, DeviceColour, Intent};
use super::draw::DrawDevice;
use super::fonts::{FontSet, RenderFont};
use super::function::Function;
use super::gamut::GroupSpace;
use super::image::{self, Data};
use super::oc::OptionalContent;
use super::path::{Path, Seg, max_scale};
use super::raster::FillRule;
use super::raster::IRect;
use super::shading::Shading;
use super::stroke::{Cap, Join, StrokeStyle};
use super::{Blend, Device, Mask, Paint, Raster};
use crate::content::{
    InlineImage, MAX_FORM_DEPTH, Matrix, Op, concat, matrix_of, number, parse_charged,
};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, ObjId, Object, Stream};
use crate::pagetree::Page;
use crate::work;

/// Saved graphics states beyond this are not kept (their `Q` is ignored).
const MAX_STATE_DEPTH: usize = 256;
/// Tiling pattern cells drawn one by one, straight onto the page; more
/// are drawn once into a tile and repeated.
const MAX_REPLAYED_CELLS: f64 = 64.0;
/// Most cells replayed when a tile can't be made (D62's cell limit).
const MAX_CELLS: f64 = 1_000_000.0;
/// Largest tile side in pixels.
const MAX_TILE_SIDE: f64 = 8192.0;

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
    /// Inside a `d1` Type 3 glyph or an uncoloured pattern: colour
    /// operators are ignored.
    uncoloured: bool,
    /// The CTM this content stream started with: pattern space is
    /// relative to it (§8.7.3.1).
    base: Matrix,
    /// Pattern names given with `scn` / `SCN`.
    fill_pattern: Option<Name>,
    stroke_pattern: Option<Name>,
    /// Blend mode (`/BM`, #121).
    blend: Blend,
    /// Soft mask (`/SMask` in an ExtGState, #121).
    soft: Option<Rc<Soft>>,
    /// Rendering intent (`ri`, `/RI`, D184).
    intent: Intent,
}

/// A soft mask set by an ExtGState (#121), drawn at device resolution
/// only where something is painted through it, and grown when later
/// painting reaches further (render-speed plan 2.4). Drawing a mask over
/// its whole `/BBox`, often the page, cost hundreds of ms on pages with
/// many small masked objects.
#[derive(Debug)]
struct Soft {
    /// The mask dictionary (or a reference to it).
    sm: Object,
    /// The CTM it was set under.
    ctm: Matrix,
    depth: usize,
    drawn: RefCell<Drawn>,
    /// The clip's device area each time it was set: what drawing it
    /// whole when set would have covered.
    reach: std::cell::Cell<Option<[f64; 4]>>,
}

#[derive(Debug)]
enum Drawn {
    /// The mask over the pixels drawn so far (none at first: then it is
    /// only its value outside them), and how many times it was drawn.
    Mask(Rc<Mask>, u32),
    /// Drawing it failed: nothing is masked, as when a mask can't be drawn.
    Failed,
}

impl Soft {
    /// What the device masks with now.
    fn mask(&self) -> Option<Rc<Mask>> {
        match &*self.drawn.borrow() {
            Drawn::Mask(m, _) => Some(Rc::clone(m)),
            Drawn::Failed => None,
        }
    }
}

/// Device-pixel bounds of `path`'s points under `m`, widened by `pad`
/// pixels: `None` when it has none, unbounded when they aren't finite.
/// Curves stay inside their control points.
fn path_bounds(path: &Path, m: &Matrix, pad: f64) -> Option<[f64; 4]> {
    let mut r = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut add = |(x, y): (f64, f64)| {
        let (u, v) = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
        r = [r[0].min(u), r[1].min(v), r[2].max(u), r[3].max(v)];
    };
    for seg in &path.segs {
        match *seg {
            Seg::Move(p) | Seg::Line(p) => add(p),
            Seg::Cubic(a, b, c) => {
                add(a);
                add(b);
                add(c);
            }
            Seg::Close => {}
        }
    }
    if r[0] > r[2] || r[1] > r[3] {
        return None;
    }
    let r = [r[0] - pad, r[1] - pad, r[2] + pad, r[3] + pad];
    if r.iter().all(|v| v.is_finite()) {
        Some(r)
    } else {
        let i = f64::INFINITY;
        Some([-i, -i, i, i])
    }
}

/// The smallest area `[x0 y0 x1 y1]` holding both.
fn join(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// The overlap of two areas `[x0 y0 x1 y1]`.
fn meet(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

/// The device-pixel bounds `[x0 y0 x1 y1]` of form `g`'s BBox, drawn
/// under `ctm` onto a canvas with pixel matrix `base`; `None` without a
/// usable BBox.
fn group_area(doc: &Document, g: &Object, ctm: &Matrix, base: &Matrix) -> Option<[f64; 4]> {
    let Ok(Object::Stream(s)) = doc.resolve(g) else {
        return None;
    };
    let b =
        crate::content::Rect::from_array(s.dict.get(b"BBox").and_then(|o| doc.resolve(o).ok()))?;
    let matrix = matrix_of(s.dict.get(b"Matrix").and_then(|o| doc.resolve(o).ok()));
    let m = concat(&concat(&matrix, ctm), base);
    let mut r = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for (x, y) in [(b.x0, b.y0), (b.x1, b.y0), (b.x0, b.y1), (b.x1, b.y1)] {
        let (u, v) = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
        r = [r[0].min(u), r[1].min(v), r[2].max(u), r[3].max(v)];
    }
    r.iter().all(|v| v.is_finite()).then_some(r)
}

/// Whether two soft masks are the same one.
fn same_mask(a: Option<&Rc<Soft>>, b: Option<&Rc<Soft>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// Soft masks drawn, by mask dictionary and CTM (#121): documents set the
/// same one again and again, and use few. A list keeps the WASM small.
type MaskCache = Vec<(MaskKey, Option<Rc<Soft>>)>;
/// The mask's object, its CTM, and for a mask given directly (not as an
/// object) the dictionary: the same group with another `/TR` or `/BC` is
/// another mask (D207).
type MaskKey = (ObjId, [u64; 6], Option<Object>);
/// Soft masks kept at once; the list empties when full.
const MAX_CACHED_MASKS: usize = 32;

/// What drawing a soft mask works from, kept so that another mask with the
/// same group, matrix and area, or the same `/TR`, doesn't repeat it (D207).
#[derive(Default)]
struct Planes {
    /// The levels a group draws to before `/TR`, by everything that decides
    /// them: the group, the matrices, the area, the backdrop and the forms
    /// being run.
    levels: Vec<(LevelKey, Rc<Levels>)>,
    /// Transfer functions, by object.
    trs: Vec<(ObjId, Rc<RefCell<Transfer>>)>,
}

/// Planes kept at once, and the largest worth keeping, in pixels.
const MAX_PLANES: usize = 4;
const MAX_PLANE: usize = 1 << 20;

#[derive(PartialEq)]
struct LevelKey {
    group: ObjId,
    ctm: [u64; 6],
    base: [u64; 6],
    area: [i32; 4],
    window: [i32; 4],
    luminosity: bool,
    background: [u64; 4],
    depth: usize,
    active: Vec<ObjId>,
}

/// A group's levels over `width × height` pixels, before `/TR`.
struct Levels {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

/// A soft mask's transfer function `/TR` over the 256 levels, worked out
/// for a level when it is first met: a mask is mostly a few levels.
struct Transfer {
    f: Function,
    table: [u16; 256],
}

impl Transfer {
    fn level(&mut self, v: u8) -> u8 {
        let t = self.table.get(usize::from(v)).copied().unwrap_or(u16::MAX);
        if let Ok(t) = u8::try_from(t) {
            return t;
        }
        let mut out = Vec::new();
        self.f.eval(&[f64::from(v) / 255.0], &mut out);
        let y = out.first().copied().unwrap_or(f64::from(v) / 255.0);
        let y = (y.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        if let Some(t) = self.table.get_mut(usize::from(v)) {
            *t = u16::from(y);
        }
        y
    }
}

/// A device that draws nothing and keeps the shape of the fills and
/// stencil masks painted onto it, in page space (D185).
#[derive(Default)]
struct Shape {
    path: Path,
    work: u64,
}

impl Device for Shape {
    fn take_work(&mut self) -> u64 {
        std::mem::take(&mut self.work)
    }
    fn fill_path(&mut self, path: &Path, _: FillRule, ctm: &Matrix, _: &Paint) -> Result<()> {
        self.work = self
            .work
            .saturating_add((path.segs.len() as u64).saturating_mul(40));
        self.path.segs.extend(path.transform(ctm).segs);
        Ok(())
    }
    fn stroke_path(&mut self, _: &Path, _: &StrokeStyle, _: &Matrix, _: &Paint) -> Result<()> {
        Ok(())
    }
    fn clip_path(&mut self, _: &Path, _: FillRule, _: &Matrix) -> Result<()> {
        Ok(())
    }
    fn pop_clip(&mut self) {}
    fn clip_stroke(&mut self, _: &Path, _: &StrokeStyle, _: &Matrix) -> Result<()> {
        Ok(())
    }
    fn fill_shading(&mut self, _: &Shading, _: &Matrix, _: f64) -> Result<()> {
        Ok(())
    }
    fn fill_tiles(&mut self, _: &Raster, _: &Matrix, _: f64) -> Result<()> {
        Ok(())
    }
    fn fill_image(&mut self, _: &Raster, _: &Matrix, _: f64) -> Result<()> {
        Ok(())
    }
    fn fill_image_mask(&mut self, mask: &Raster, ctm: &Matrix, _: &Paint) -> Result<()> {
        if let Some(p) = image::stencil_path(mask) {
            self.path.segs.extend(p.transform(ctm).segs);
        }
        Ok(())
    }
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
            base: ctm,
            fill_pattern: None,
            stroke_pattern: None,
            blend: Blend::Normal,
            soft: None,
            intent: Intent::default(),
        }
    }

    /// Change the rendering intent, for the colour spaces now set too.
    fn set_intent(&mut self, i: Intent) {
        if i == self.intent {
            return;
        }
        self.intent = i;
        for cs in [&mut self.fill_cs, &mut self.stroke_cs] {
            if cs.uses_intent() {
                Rc::make_mut(cs).set_intent(i);
            }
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
/// Fonts loaded by object, kept between renders in a `RenderCache` (D74).
pub(crate) type FontCache = HashMap<ObjId, Rc<RenderFont>>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_page(
    doc: &Document,
    page: &Page,
    dev: &mut dyn Device,
    sub_fonts: &FontSet,
    fonts: &mut FontCache,
    annotations: bool,
    codecs: &crate::codecs::Codecs,
    layers: &[(ObjId, bool)],
    text: bool,
) -> Result<()> {
    let ops = page_ops(doc, page)?;
    let res = dict_of(doc, page.dict.get(b"Resources"));
    let mut it = Interp {
        doc,
        dev,
        active: HashSet::new(),
        fonts: std::mem::take(fonts),
        sub_fonts,
        codecs,
        masks: Vec::new(),
        planes: Planes::default(),
        soft: None,
        oc: OptionalContent::of(doc, layers).map(Rc::new),
        hidden: 0,
        text,
        marked: Vec::new(),
        knockouts: 0,
    };
    // A page group in a Gray or CMYK space (§11.4.7, D188).
    let page_space = dict_of(doc, page.dict.get(b"Group"))
        .filter(|g| {
            g.get(b"S")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(Object::as_name)
                == Some(b"Transparency".as_slice())
        })
        .and_then(|g| GroupSpace::of_group(doc, g, res))
        .filter(|s| !s.is_rgb());
    if let Some(s) = &page_space {
        it.dev.page_group(s);
    }
    let mut r = it.run(&ops, res, GState::new(crate::content::IDENTITY), 0);
    it.dev.end_page_group();
    if r.is_ok() && annotations {
        r = it.annotations(page);
    }
    *fonts = std::mem::take(&mut it.fonts);
    r?;
    // What a soft mask or the page group drew, and any error swallowed on
    // the way.
    doc.spend(dev.take_work())?;
    doc.check_work()
}

/// What draws an annotation's appearance: the stream, the resources it
/// falls back on, and where it goes.
type DrawAppearance<'a> = dyn FnMut(&Object, Option<&Dict>, Matrix) -> Result<()> + 'a;

impl Document {
    /// Call `draw(appearance, parent resources, matrix)` for what is drawn
    /// over a page's content for its annotations (#122, D91): each
    /// one's normal appearance, as flattening places it (D31): `/AP /N`,
    /// or its `/AS` state, mapped from its transformed `/BBox` onto
    /// `/Rect`. Hidden and no-view annotations, and pop-ups, aren't drawn.
    /// Widgets whose appearance has no `/Resources` use the form's `/DR`.
    /// Text and choice widgets without an appearance, or all of them under
    /// `/NeedAppearances`, get one generated from their value (D94).
    pub(crate) fn appearances(
        &self,
        page: &Page,
        oc: Option<&OptionalContent>,
        draw: &mut DrawAppearance<'_>,
    ) -> Result<()> {
        let doc = self;
        let Ok(Object::Array(annots)) = doc.get_key(&page.dict, b"Annots") else {
            return Ok(());
        };
        let acro = doc.acroform();
        let dr = acro
            .as_ref()
            .and_then(|a| doc.get_key(a, b"DR").ok()?.as_dict().cloned());
        let need = acro
            .as_ref()
            .is_some_and(|a| matches!(doc.get_key(a, b"NeedAppearances"), Ok(Object::Bool(true))));
        let rotate = crate::redact::DisplayFrame::of(doc, page).rotate;
        // Widget → its terminal field, built on first use.
        let mut fields: Option<HashMap<ObjId, ObjId>> = None;
        for a in annots {
            let Ok(Object::Dict(d)) = doc.resolve(a) else {
                continue;
            };
            let subtype = doc.get_key(d, b"Subtype").ok().and_then(Object::as_name);
            if subtype == Some(b"Popup".as_slice()) {
                continue;
            }
            if let (Some(oc), Some(o)) = (oc, d.get(b"OC"))
                && !oc.visible(doc, o)
            {
                continue;
            }
            let widget = subtype == Some(b"Widget".as_slice());
            let placed = doc.placement(d);
            let generated = match (widget, a.as_ref_id()) {
                (true, Some(id)) if acro.is_some() && (need || placed.is_none()) => {
                    let map = fields.get_or_insert_with(|| {
                        let mut m = HashMap::new();
                        for f in doc.locate_fields().iter() {
                            for w in &f.widgets {
                                m.insert(*w, f.id);
                            }
                        }
                        m
                    });
                    match map.get(&id) {
                        Some(field) if !hidden(doc, d) => doc
                            .generated_appearance(*field, id)
                            .zip(rect_origin(doc, d)),
                        _ => None,
                    }
                }
                _ => None,
            };
            let parent = if widget { dr.as_ref() } else { None };
            let (ap, m) = match (generated, placed) {
                (Some((s, (x, y))), _) => (Object::Stream(Box::new(s)), [1.0, 0.0, 0.0, 1.0, x, y]),
                (None, Some(p)) => p,
                (None, None) => continue,
            };
            // NoRotate (`/F` bit 5): upright on a rotated page, turned
            // about the rectangle's upper-left corner (§12.5.3, D96).
            let m = match (no_rotate(doc, d), rotate, upper_left(doc, d)) {
                (true, r @ (90 | 180 | 270), Some((px, py))) => {
                    let (sin, cos) = (r as f64).to_radians().sin_cos();
                    let turn = [cos, sin, -sin, cos, 0.0, 0.0];
                    let about = concat(
                        &concat(&[1.0, 0.0, 0.0, 1.0, -px, -py], &turn),
                        &[1.0, 0.0, 0.0, 1.0, px, py],
                    );
                    concat(&m, &about)
                }
                _ => m,
            };
            draw(&ap, parent, m)?;
        }
        Ok(())
    }
}

/// The blend mode an ExtGState sets: `/BM` as a name, or an array to take
/// the first known one of (§11.6.3).
fn blend_of(doc: &Document, ext: &Dict) -> Option<Blend> {
    match doc.resolve(ext.get(b"BM")?).ok()? {
        Object::Name(n) => Blend::from_name(n.as_bytes()),
        Object::Array(a) => a
            .iter()
            .find_map(|o| doc.resolve(o).ok()?.as_name().and_then(Blend::from_name)),
        _ => None,
    }
}

/// Whether the page's own content sets a blend mode that would show the
/// paper through, so that it has to be drawn as an isolated group and only
/// then put on the paper (§11.4.7, D266): any but Normal and, on `white`
/// paper, Multiply. That one is linear in the backdrop and gives the source
/// over white, so blending over the paper equals isolating and then
/// papering. It is by far the most common mode, and those pages keep their
/// speed and bytes.
pub(crate) fn blends_with_paper(doc: &Document, page: &Page, white: bool) -> Result<bool> {
    let res = dict_of(doc, page.dict.get(b"Resources"));
    let blends = ops_blend(
        doc,
        &page_ops(doc, page)?,
        res,
        white,
        &mut HashSet::new(),
        0,
    );
    // It stops looking once over the work limit.
    doc.check_work()?;
    Ok(blends)
}

/// [`blends_with_paper`] over one content stream and the forms it draws,
/// each looked into once (`seen`).
fn ops_blend(
    doc: &Document,
    ops: &[Op],
    res: Option<&Dict>,
    white: bool,
    seen: &mut HashSet<ObjId>,
    depth: usize,
) -> bool {
    ops.iter().any(|op| {
        let kind: &[u8] = match op.operator() {
            b"gs" => b"ExtGState",
            b"Do" => b"XObject",
            _ => return false,
        };
        let Some(Object::Name(name)) = op.operands().first() else {
            return false;
        };
        let Some(entry) = res
            .and_then(|r| dict_of(doc, r.get(kind)))
            .and_then(|d| d.get(name.as_bytes()))
        else {
            return false;
        };
        if kind == b"ExtGState" {
            return dict_of(doc, Some(entry))
                .and_then(|e| blend_of(doc, e))
                .is_some_and(|b| b != Blend::Normal && !(white && b == Blend::Multiply));
        }
        let id = entry.as_ref_id();
        if depth >= MAX_FORM_DEPTH || id.is_some_and(|id| !seen.insert(id)) {
            return false;
        }
        let Ok(Object::Stream(s)) = doc.resolve(entry) else {
            return false;
        };
        // Images aren't content; a form may leave `/Subtype` out.
        let subtype = doc.get_key(&s.dict, b"Subtype").ok();
        if subtype
            .and_then(Object::as_name)
            .is_some_and(|t| t != b"Form")
        {
            return false;
        }
        // What blends inside an isolated group never meets the page.
        if let Some(g) = dict_of(doc, s.dict.get(b"Group"))
            && doc.get_key(g, b"S").ok().and_then(Object::as_name)
                == Some(b"Transparency".as_slice())
            && matches!(doc.get_key(g, b"I"), Ok(Object::Bool(true)))
        {
            return false;
        }
        let res = dict_of(doc, s.dict.get(b"Resources")).or(res);
        stream_ops(doc, id, s)
            .ok()
            .flatten()
            .is_some_and(|ops| ops_blend(doc, &ops, res, white, seen, depth.saturating_add(1)))
    })
}

/// The page's content, parsed, from the document's cache when it's there
/// (plan 3.4b).
fn page_ops(doc: &Document, page: &Page) -> Result<Arc<Vec<Op>>> {
    let contents = page.dict.get(b"Contents");
    if let Some(ops) = doc.contents.borrow().page(page.id, contents) {
        return Ok(ops);
    }
    let ops = Arc::new(parse_charged(doc, &page_content(doc, page)?)?);
    doc.contents
        .borrow_mut()
        .insert_page(page.id, contents, &ops);
    Ok(ops)
}

/// Stream `s`, object `id` when it's indirect, parsed, from the document's
/// cache when it's there (plan 3.4b). `None` when it can't be decoded.
fn stream_ops(doc: &Document, id: Option<ObjId>, s: &Stream) -> Result<Option<Arc<Vec<Op>>>> {
    if let Some(ops) = id.and_then(|id| doc.contents.borrow().stream(id)) {
        return Ok(Some(ops));
    }
    let Ok(bytes) = doc.decoded(s) else {
        return Ok(None);
    };
    let ops = Arc::new(parse_charged(doc, &bytes)?);
    if let Some(id) = id {
        doc.contents.borrow_mut().insert_stream(id, &ops);
    }
    Ok(Some(ops))
}

/// The page's content streams, decoded and joined, up to the first one
/// that can't be decoded.
fn page_content(doc: &Document, page: &Page) -> Result<Vec<u8>> {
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
                // One stream listed many times joins into gigabytes: stop
                // as soon as parsing it would be over.
                if crate::work::parsing(out.len().saturating_add(bytes.len())) > doc.work_left() {
                    doc.spend(u64::MAX)?;
                }
                out.extend_from_slice(&bytes);
                out.push(b'\n');
            }
            Err(_) => break,
        }
    }
    Ok(out)
}

fn dict_of<'a>(doc: &'a Document, o: Option<&'a Object>) -> Option<&'a Dict> {
    match doc.resolve(o?).ok()? {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Whether annotation `d` is hidden or no-view (`/F` bits 2 and 6).
fn hidden(doc: &Document, d: &Dict) -> bool {
    matches!(doc.get_key(d, b"F"), Ok(Object::Integer(f)) if f & 0b10_0010 != 0)
}

/// Whether annotation `d` has the NoRotate flag (`/F` bit 5).
fn no_rotate(doc: &Document, d: &Dict) -> bool {
    matches!(doc.get_key(d, b"F"), Ok(Object::Integer(f)) if f & 0b1_0000 != 0)
}

/// The upper-left corner of annotation `d`'s `/Rect`.
fn upper_left(doc: &Document, d: &Dict) -> Option<(f64, f64)> {
    let Ok(Object::Array(r)) = doc.get_key(d, b"Rect") else {
        return None;
    };
    let n: Vec<f64> = r
        .iter()
        .filter_map(|v| number(doc.resolve(v).ok()?))
        .collect();
    let [x0, y0, x1, y1] = n.as_slice() else {
        return None;
    };
    Some((x0.min(*x1), y0.max(*y1)))
}

/// The lower-left corner of annotation `d`'s `/Rect`.
fn rect_origin(doc: &Document, d: &Dict) -> Option<(f64, f64)> {
    let Ok(Object::Array(r)) = doc.get_key(d, b"Rect") else {
        return None;
    };
    let n: Vec<f64> = r
        .iter()
        .filter_map(|v| number(doc.resolve(v).ok()?))
        .collect();
    let [x0, y0, x1, y1] = n.as_slice() else {
        return None;
    };
    let (x, y) = (x0.min(*x1), y0.min(*y1));
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

/// What a pattern paints through.
enum Through<'p> {
    Fill(&'p Path, FillRule),
    Stroke(&'p Path),
}

/// The inverse of an affine matrix.
fn invert(m: &Matrix) -> Option<Matrix> {
    let det = m[0] * m[3] - m[1] * m[2];
    if !(det.is_finite() && det.abs() > 1e-300) {
        return None;
    }
    Some([
        m[3] / det,
        -m[1] / det,
        -m[2] / det,
        m[0] / det,
        (m[2] * m[5] - m[3] * m[4]) / det,
        (m[1] * m[4] - m[0] * m[5]) / det,
    ])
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
    /// Optional image decoders (D112).
    codecs: &'a crate::codecs::Codecs,
    /// Soft masks set so far (#121).
    masks: MaskCache,
    /// What soft masks share (D207).
    planes: Planes,
    /// The soft mask the device masks with now.
    soft: Option<Rc<Soft>>,
    /// The document's optional content (D95); `None` shows everything.
    oc: Option<Rc<OptionalContent>>,
    /// Hidden marked-content sections (`BDC /OC`) open around the current
    /// operator: while above 0, nothing is painted (D95).
    hidden: usize,
    /// Whether text is painted; it moves and clips either way
    /// ([`crate::RenderOptions::text`]).
    text: bool,
    /// Open marked-content sections, and whether each hides its content.
    marked: Vec<bool>,
    /// Knockout groups (`/K true`) begun and not yet ended, anywhere
    /// among the open groups (D196): while 0, nothing asks the device
    /// whether the innermost group is one.
    knockouts: usize,
}

impl Interp<'_> {
    /// Count `units` and the device's drawing against the document's work
    /// limit (`Limits::max_work`).
    fn charge(&mut self, units: u64) -> Result<()> {
        self.doc.spend(units.saturating_add(self.dev.take_work()))
    }

    fn run(&mut self, ops: &[Op], res: Option<&Dict>, start: GState, depth: usize) -> Result<()> {
        let entry_soft = start.soft.clone();
        // Marked content doesn't span content streams.
        let (entry_hidden, entry_marked) = (self.hidden, self.marked.len());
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
        // And a soft mask set without `Q`.
        if !same_mask(gs.soft.as_ref(), entry_soft.as_ref()) {
            self.set_soft(entry_soft);
        }
        self.hidden = entry_hidden;
        self.marked.truncate(entry_marked);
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
            // An object painted in another blend mode is drawn into a layer
            // of its own, then blended onto the page (#121, D78).
            let paints = match op.operator() {
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => !path.is_empty(),
                b"sh" | b"Tj" | b"TJ" | b"'" | b"\"" | b"BI" => true,
                _ => false,
            };
            if paints {
                // A tint transform runs for every paint.
                self.charge(gs.fill_cs.cost().saturating_add(gs.stroke_cs.cost()))?;
            }
            let blend = gs.blend;
            // In a knockout group every object is its own element, drawn
            // at opacity 1 so that its layer's alpha is its shape, then
            // composited with the group's initial backdrop at its opacity
            // (§11.4.6.2, D196).
            let knock = paints && self.knockouts > 0 && self.dev.in_knockout();
            let layered =
                paints && (blend != Blend::Normal || knock) && self.dev.begin_group(true, None);
            let kept = (gs.fill_alpha, gs.stroke_alpha);
            let mut opacity = 1.0;
            if layered && knock {
                opacity = match op.operator() {
                    b"S" | b"s" => kept.1,
                    b"f" | b"F" | b"f*" | b"sh" | b"BI" => kept.0,
                    // Text is filled, stroked or both by its render mode.
                    b"Tj" | b"TJ" | b"'" | b"\"" => match gs.render_mode.rem_euclid(8) & 3 {
                        1 => kept.1,
                        2 => kept.0.max(kept.1),
                        _ => kept.0,
                    },
                    // Fill and stroke in one object: the larger is its
                    // opacity, and the other part is drawn at its ratio.
                    _ => kept.0.max(kept.1),
                };
                if opacity > 0.0 {
                    gs.fill_alpha = (kept.0 / opacity).min(1.0);
                    gs.stroke_alpha = (kept.1 / opacity).min(1.0);
                }
            }
            let r = self.run_op(
                op, res, depth, gs, stack, overflow, path, cur, start_pt, clip, text,
            );
            if layered {
                if knock {
                    (gs.fill_alpha, gs.stroke_alpha) = kept;
                    self.dev.end_element(blend, opacity);
                } else {
                    self.dev.end_group(blend, 1.0, None);
                }
            }
            r?;
            let dash = gs.style.dash.len() as u64;
            self.charge(work::OP.saturating_add(dash))?;
        }
        Ok(())
    }

    /// One operator of [`Interp::run_ops`].
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn run_op(
        &mut self,
        op: &Op,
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
        {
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
                        if !same_mask(gs.soft.as_ref(), prev.soft.as_ref()) {
                            self.set_soft(prev.soft.clone());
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
                b"ri" => {
                    if let Some(i) = operands
                        .first()
                        .and_then(Object::as_name)
                        .and_then(Intent::from_name)
                    {
                        gs.set_intent(i);
                    }
                }
                b"gs" => {
                    if let Some(Object::Name(name)) = operands.first() {
                        let ext = res
                            .and_then(|r| dict_of(self.doc, r.get(b"ExtGState")))
                            .and_then(|e| dict_of(self.doc, e.get(name.as_bytes())));
                        if let Some(ext) = ext {
                            self.ext_gstate(gs, ext, depth);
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
                    // Hidden content still clips (D95).
                    if !path.is_empty() && self.hidden == 0 {
                        if self.soft.is_some() {
                            let w = if stroke { Some(&gs.style) } else { None };
                            if let Some(need) = self.paint_bounds(path, &gs.ctm, w) {
                                self.ensure_soft(Some(need));
                            }
                        }
                        if let Some(rule) = fill {
                            match gs.paint(false) {
                                Some(p) => self.dev.fill_path(path, rule, &gs.ctm, &p)?,
                                None => {
                                    self.pattern(Through::Fill(path, rule), gs, false, res, depth)?
                                }
                            }
                        }
                        if stroke {
                            match gs.paint(true) {
                                Some(p) => self.dev.stroke_path(path, &gs.style, &gs.ctm, &p)?,
                                None => {
                                    self.pattern(Through::Stroke(path), gs, true, res, depth)?
                                }
                            }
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
                        let cs =
                            Rc::new(ColourSpace::resolve(self.doc, o, res).with_intent(gs.intent));
                        let init = cs.initial();
                        // A pattern space starts with no pattern (§8.6.8).
                        if op.operator() == b"CS" {
                            gs.stroke_cs = cs;
                            gs.stroke = init;
                            gs.stroke_pattern = None;
                        } else {
                            gs.fill_cs = cs;
                            gs.fill = init;
                            gs.fill_pattern = None;
                        }
                    }
                }
                b"SC" | b"SCN" | b"sc" | b"scn" => {
                    let pat = match operands.last() {
                        Some(Object::Name(n)) => Some(n.clone()),
                        _ => None,
                    };
                    if op.operator().first() == Some(&b'S') {
                        gs.stroke = nums();
                        gs.stroke_pattern = pat;
                    } else {
                        gs.fill = nums();
                        gs.fill_pattern = pat;
                    }
                }
                b"sh" if self.hidden > 0 => {}
                b"sh" => {
                    if let Some(Object::Name(name)) = operands.first() {
                        let o = res
                            .and_then(|r| dict_of(self.doc, r.get(b"Shading")))
                            .and_then(|d| d.get(name.as_bytes()))
                            .cloned();
                        if let Some(sh) =
                            o.and_then(|o| Shading::parse(self.doc, &o, res, gs.intent))
                        {
                            self.shade(&sh, &gs.ctm, gs.fill_alpha)?;
                        }
                    }
                }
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
                        let cs =
                            Rc::new(ColourSpace::device(self.doc, want).with_intent(gs.intent));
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
                b"Do" if self.hidden > 0 => {}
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
                b"BI" if self.hidden > 0 => {}
                b"BI" => {
                    if let Op::InlineImage(ii) = op {
                        self.inline_image(ii, res, gs, depth)?;
                    }
                }
                // Marked content: `/OC` sections hide what they enclose
                // (§8.11.3.2, D95).
                b"BMC" => self.marked.push(false),
                b"BDC" => {
                    let hides = operands.first().and_then(Object::as_name)
                        == Some(b"OC".as_slice())
                        && self.oc.as_ref().is_some_and(|oc| {
                            let props = match operands.get(1) {
                                Some(Object::Name(n)) => res
                                    .and_then(|r| dict_of(self.doc, r.get(b"Properties")))
                                    .and_then(|p| p.get(n.as_bytes()))
                                    .cloned(),
                                Some(o) => Some(o.clone()),
                                None => None,
                            };
                            props.is_some_and(|p| !oc.visible(self.doc, &p))
                        });
                    self.marked.push(hides);
                    if hides {
                        self.hidden = self.hidden.saturating_add(1);
                    }
                }
                b"EMC" => {
                    let hid = self.marked.pop() == Some(true);
                    self.hidden = self.hidden.saturating_sub(usize::from(hid));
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
                    let o = res
                        .and_then(|r| dict_of(self.doc, r.get(b"Font")))
                        .and_then(|f| f.get(name.as_bytes()))
                        .filter(|o| {
                            dict_of(self.doc, Some(o)).is_some_and(crate::font::Font::is_font_dict)
                        })
                        .cloned();
                    // A font that isn't there draws as Helvetica (D231).
                    gs.font = Some(match o {
                        Some(o) => self.font(&o),
                        None => self.missing_font(),
                    });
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
    /// The Helvetica a `Tf` draws with when its font is missing (D231).
    fn missing_font(&mut self) -> Rc<RenderFont> {
        // Object 0 heads the free list and is never a font, so it keys
        // this one in the font cache.
        let key = ObjId {
            num: 0,
            generation: 65535,
        };
        let (doc, sub, codecs) = (self.doc, self.sub_fonts, self.codecs);
        let f = self.fonts.entry(key).or_insert_with(|| {
            Rc::new(RenderFont::load(
                doc,
                &crate::font::Font::missing_font_dict(),
                sub,
                codecs,
            ))
        });
        Rc::clone(f)
    }

    fn font(&mut self, o: &Object) -> Rc<RenderFont> {
        let id = o.as_ref_id();
        if let Some(f) = id.and_then(|id| self.fonts.get(&id)) {
            return Rc::clone(f);
        }
        let f = Rc::new(match dict_of(self.doc, Some(o)) {
            Some(d) => RenderFont::load(self.doc, d, self.sub_fonts, self.codecs),
            None => RenderFont::load(self.doc, &Dict::new(), self.sub_fonts, self.codecs),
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
        // Hidden text (D95), and text left out, still moves and clips.
        let shown = self.hidden == 0 && self.text;
        let (fill, stroke, clip) = (
            shown && matches!(mode, 0 | 2 | 4 | 6),
            shown && matches!(mode, 1 | 2 | 5 | 6),
            (4..=7).contains(&mode),
        );
        let draw = (fill || stroke || clip) && size != 0.0;
        // Type 3 glyphs add the shape they paint to the clip (D185); other
        // fonts clip even when their glyphs can't be drawn.
        if clip && !bytes.is_empty() && font.type3.is_none() {
            text.clipping = true;
        }
        // Glyphs shown in a pattern, filled or stroked together at the end.
        let (pat_fill, pat_stroke) = (
            fill && gs.paint(false).is_none() && gs.fill_pattern.is_some(),
            stroke && gs.paint(true).is_none() && gs.stroke_pattern.is_some(),
        );
        let mut pat_path = Path::default();
        let text_style = StrokeStyle {
            text: true,
            ..gs.style.clone()
        };
        // Glyph space → user space, for a glyph at text matrix `tm`.
        let glyph_matrix = |origin: (f64, f64), tm: &Matrix| {
            let trm = concat(&[size * th, 0.0, 0.0, size, 0.0, gs.rise], tm);
            let pre = if geom.vertical {
                [1.0, 0.0, 0.0, 1.0, -origin.0, -origin.1]
            } else {
                crate::content::IDENTITY
            };
            concat(&concat(&pre, &geom.matrix), &trm)
        };
        // The text matrix after a glyph.
        let advance = |word_space: bool, width: f64, vertical_advance: f64, tm: &Matrix| {
            let ws = if word_space { gs.word_spacing } else { 0.0 };
            let (tx, ty) = if geom.vertical {
                let (_, w1) = geom.to_text(0.0, vertical_advance);
                (0.0, w1 * size + gs.char_spacing + ws)
            } else {
                let (w0, _) = geom.to_text(width, 0.0);
                ((w0 * size + gs.char_spacing + ws) * th, 0.0)
            };
            concat(&[1.0, 0.0, 0.0, 1.0, tx, ty], tm)
        };
        // A soft mask is drawn once over the whole string rather than
        // grown glyph by glyph.
        if draw && (fill || stroke) && font.type3.is_none() && self.soft.is_some() {
            let style = if stroke { Some(&text_style) } else { None };
            let mut tm = text.tm;
            let mut need: Option<[f64; 4]> = None;
            for g in geom.glyphs(bytes) {
                if let Some(outline) = font.outline(self.doc, g.code, g.len, g.width)
                    && let Some(b) = self.paint_bounds(
                        &outline,
                        &concat(&glyph_matrix(g.origin, &tm), &gs.ctm),
                        style,
                    )
                {
                    need = Some(need.map_or(b, |n| join(n, b)));
                }
                tm = advance(g.word_space, g.width, g.vertical_advance, &tm);
            }
            if need.is_some() {
                self.ensure_soft(need);
            }
        }
        let glyph_cost = work::GLYPH
            .saturating_add(if stroke {
                text_style.dash.len() as u64
            } else {
                0
            })
            .saturating_add(if fill { gs.fill_cs.cost() } else { 0 })
            .saturating_add(if stroke { gs.stroke_cs.cost() } else { 0 });
        for g in geom.glyphs(bytes) {
            self.charge(glyph_cost)?;
            // Outlines gathered for a pattern or a clip are held until
            // the string, or the text object, ends.
            if pat_path.segs.len().max(text.clip.segs.len()) > self.dev.spare_bytes() / 128 {
                return Err(Error::new(
                    ErrorKind::InvalidArgument,
                    format!(
                        "text outlines need more than the {}-byte render limit",
                        self.dev.spare_bytes()
                    ),
                ));
            }
            if draw {
                let gm = glyph_matrix(g.origin, &text.tm);
                if let Some(t3) = &font.type3 {
                    if fill || stroke {
                        self.type3_glyph(t3, g.code, &gm, res, depth, gs, None)?;
                    }
                    // A clipping mode adds what the glyph paints to the
                    // clip; one that paints no shape (a coloured image,
                    // say) leaves it alone rather than clipping all away.
                    if clip {
                        let before = text.clip.segs.len();
                        self.type3_glyph(t3, g.code, &gm, res, depth, gs, Some(&mut text.clip))?;
                        text.clipping |= text.clip.segs.len() > before;
                    }
                } else if let Some(outline) = font.outline(self.doc, g.code, g.len, g.width) {
                    if self.soft.is_some() && ((fill && gs.paint(false).is_some()) || stroke) {
                        let w = if stroke { Some(&text_style) } else { None };
                        if let Some(need) = self.paint_bounds(&outline, &concat(&gm, &gs.ctm), w) {
                            self.ensure_soft(Some(need));
                        }
                    }
                    if fill && let Some(p) = gs.paint(false) {
                        self.dev.fill_glyph(&outline, &gm, &gs.ctm, &p)?;
                    }
                    // The outline in user space only where it's needed: a
                    // plain fill doesn't (D233).
                    if stroke || pat_fill || pat_stroke || clip {
                        let user = outline.transform(&gm);
                        if stroke && let Some(p) = gs.paint(true) {
                            self.dev.stroke_path(&user, &text_style, &gs.ctm, &p)?;
                        }
                        if pat_fill || pat_stroke {
                            pat_path.segs.extend(user.segs.iter().cloned());
                        }
                        if clip {
                            text.clip.segs.extend(user.transform(&gs.ctm).segs);
                        }
                    }
                } else if fill || stroke {
                    font.missing_glyph(self.doc, g.code, g.len);
                }
            }
            text.tm = advance(g.word_space, g.width, g.vertical_advance, &text.tm);
        }
        if pat_fill && !pat_path.is_empty() {
            self.pattern(
                Through::Fill(&pat_path, FillRule::NonZero),
                gs,
                false,
                res,
                depth,
            )?;
        }
        if pat_stroke && !pat_path.is_empty() {
            let path_style = std::mem::replace(&mut gs.style, text_style);
            let r = self.pattern(Through::Stroke(&pat_path), gs, true, res, depth);
            gs.style = path_style;
            r?;
        }
        Ok(())
    }

    /// Paint a shading over the clip, within its `/BBox`.
    fn shade(&mut self, sh: &Shading, ctm: &Matrix, alpha: f64) -> Result<()> {
        if let Some([x0, y0, x1, y1]) = sh.bbox {
            let mut p = Path::default();
            p.rect(x0, y0, x1 - x0, y1 - y0);
            self.dev.clip_path(&p, FillRule::NonZero, ctm)?;
            self.ensure_soft(None);
            let r = self.fill_shading(sh, ctm, alpha);
            self.dev.pop_clip();
            return r;
        }
        self.ensure_soft(None);
        self.fill_shading(sh, ctm, alpha)
    }

    fn fill_shading(&mut self, sh: &Shading, ctm: &Matrix, alpha: f64) -> Result<()> {
        // Its mesh, read again at every use.
        self.charge(sh.parse_cost())?;
        self.dev.work_room(self.doc.work_left());
        self.dev.fill_shading(sh, ctm, alpha)
    }

    /// Paint the current fill (or stroke) pattern through a path's fill or
    /// stroke (§8.7.3): clip to it, then paint the pattern over the clip.
    fn pattern(
        &mut self,
        through: Through<'_>,
        gs: &GState,
        stroke: bool,
        res: Option<&Dict>,
        depth: usize,
    ) -> Result<()> {
        let (cs, name) = if stroke {
            (&gs.stroke_cs, &gs.stroke_pattern)
        } else {
            (&gs.fill_cs, &gs.fill_pattern)
        };
        let (ColourSpace::Pattern(_), Some(name)) = (&**cs, name) else {
            return Ok(());
        };
        let Some(obj) = res
            .and_then(|r| dict_of(self.doc, r.get(b"Pattern")))
            .and_then(|d| d.get(name.as_bytes()))
            .cloned()
        else {
            return Ok(());
        };
        match through {
            Through::Fill(p, rule) => self.dev.clip_path(p, rule, &gs.ctm)?,
            Through::Stroke(p) => self.dev.clip_stroke(p, &gs.style, &gs.ctm)?,
        }
        let r = self.paint_pattern(&obj, gs, stroke, res, depth);
        self.dev.pop_clip();
        r
    }

    /// Paint a pattern over the whole clip.
    fn paint_pattern(
        &mut self,
        obj: &Object,
        gs: &GState,
        stroke: bool,
        res: Option<&Dict>,
        depth: usize,
    ) -> Result<()> {
        let doc = self.doc;
        let id = obj.as_ref_id();
        if depth >= MAX_FORM_DEPTH || id.is_some_and(|id| self.active.contains(&id)) {
            return Ok(());
        }
        let Some(dict) = dict_of(doc, Some(obj)) else {
            return Ok(());
        };
        let get = |k: &[u8]| dict.get(k).and_then(|o| doc.resolve(o).ok());
        let alpha = if stroke {
            gs.stroke_alpha
        } else {
            gs.fill_alpha
        };
        // Pattern space → page space.
        let pm = concat(&matrix_of(get(b"Matrix")), &gs.base);
        match get(b"PatternType").and_then(number).map(|v| v as i64) {
            Some(2) => {
                let Some(sh) = dict
                    .get(b"Shading")
                    .and_then(|o| Shading::parse(doc, o, res, gs.intent))
                else {
                    return Ok(());
                };
                if let Some(c) = sh.background.as_ref().and_then(|b| sh.cs.to_device(b)) {
                    // Everywhere the clip reaches, under the shading.
                    let mut p = Path::default();
                    p.rect(-1e7, -1e7, 2e7, 2e7);
                    let paint = Paint { colour: c, alpha };
                    self.dev
                        .fill_path(&p, FillRule::NonZero, &crate::content::IDENTITY, &paint)?;
                }
                self.shade(&sh, &pm, alpha)
            }
            Some(1) => {
                let Ok(Object::Stream(st)) = doc.resolve(obj) else {
                    return Ok(());
                };
                let (cs, comps) = if stroke {
                    (&gs.stroke_cs, &gs.stroke)
                } else {
                    (&gs.fill_cs, &gs.fill)
                };
                // An uncoloured pattern (PaintType 2) takes its colour
                // from `scn`, in the pattern space's underlying space.
                let colour = if get(b"PaintType").and_then(number) == Some(2.0) {
                    match &**cs {
                        ColourSpace::Pattern(Some(base)) => match base.to_device(comps) {
                            Some(c) => Some(c),
                            None => return Ok(()),
                        },
                        _ => return Ok(()),
                    }
                } else {
                    None
                };
                if let Some(id) = id {
                    self.active.insert(id);
                }
                let r = self.tiling(st, &pm, colour, alpha, depth);
                if let Some(id) = id {
                    self.active.remove(&id);
                }
                r
            }
            _ => Ok(()),
        }
    }

    /// Tile a pattern cell over the clip (§8.7.3.3). A few cells are each
    /// drawn straight onto the page; more are drawn once into a raster at
    /// device resolution, which then repeats.
    fn tiling(
        &mut self,
        st: &Stream,
        pm: &Matrix,
        colour: Option<DeviceColour>,
        alpha: f64,
        depth: usize,
    ) -> Result<()> {
        let doc = self.doc;
        let get = |k: &[u8]| st.dict.get(k).and_then(|o| doc.resolve(o).ok());
        let Some(bbox) = crate::content::Rect::from_array(get(b"BBox")) else {
            return Ok(());
        };
        let (Some(xs), Some(ys)) = (
            get(b"XStep").and_then(number),
            get(b"YStep").and_then(number),
        ) else {
            return Ok(());
        };
        let good = |v: f64| v.is_finite() && v.abs() > 1e-9 && v.abs() < 1e9;
        if !good(xs)
            || !good(ys)
            || ![bbox.x0, bbox.y0, bbox.x1, bbox.y1]
                .iter()
                .all(|v| v.is_finite())
        {
            return Ok(());
        }
        let Ok(bytes) = doc.decoded(st) else {
            return Ok(());
        };
        let ops = parse_charged(doc, &bytes)?;
        let res_owned = dict_of(doc, st.dict.get(b"Resources")).cloned();
        let res = res_owned.as_ref();
        let start = |ctm: Matrix| {
            let mut g = GState::new(ctm);
            if let Some(c) = colour {
                let (cs, v) = match c {
                    DeviceColour::Gray(g) => (ColourSpace::Gray, vec![g]),
                    DeviceColour::Rgb(v) => (ColourSpace::Rgb, v.to_vec()),
                    DeviceColour::Cmyk(v) => (ColourSpace::Cmyk, v.to_vec()),
                };
                let cs = Rc::new(cs);
                g.fill_cs = Rc::clone(&cs);
                g.stroke_cs = cs;
                g.fill.clone_from(&v);
                g.stroke = v;
                g.uncoloured = true;
            }
            g
        };
        let mut cell_clip = Path::default();
        cell_clip.rect(bbox.x0, bbox.y0, bbox.x1 - bbox.x0, bbox.y1 - bbox.y0);

        // The cells the clip can reach, in pattern space.
        let (Some(pix), Some(area)) = (self.dev.pixel_matrix(), self.dev.device_area()) else {
            return Ok(());
        };
        let to_dev = concat(pm, &pix);
        let Some(inv) = invert(&to_dev) else {
            return Ok(());
        };
        let [ax0, ay0, ax1, ay1] = area;
        let (mut u0, mut v0, mut u1, mut v1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (x, y) in [(ax0, ay0), (ax1, ay0), (ax1, ay1), (ax0, ay1)] {
            let (u, v) = crate::content::transform(&inv, x, y);
            u0 = u0.min(u);
            v0 = v0.min(v);
            u1 = u1.max(u);
            v1 = v1.max(v);
        }
        let span = |lo: f64, hi: f64, b0: f64, b1: f64, step: f64| {
            let (a, b) = ((lo - b1) / step, (hi - b0) / step);
            (a.min(b).floor(), a.max(b).ceil())
        };
        let (i0, i1) = span(u0, u1, bbox.x0, bbox.x1, xs);
        let (j0, j1) = span(v0, v1, bbox.y0, bbox.y1, ys);
        let cells = (i1 - i0 + 1.0) * (j1 - j0 + 1.0);
        if !cells.is_finite() || cells <= 0.0 {
            return Ok(());
        }
        let replay = |it: &mut Self, i0: f64, i1: f64, j0: f64, j1: f64| -> Result<()> {
            let mut j = j0;
            while j <= j1 {
                let mut i = i0;
                while i <= i1 {
                    let ctm = concat(&[1.0, 0.0, 0.0, 1.0, i * xs, j * ys], pm);
                    let mut g = start(ctm);
                    it.dev.clip_path(&cell_clip, FillRule::NonZero, &ctm)?;
                    g.clips = 1;
                    it.charge(work::FORM)?;
                    it.run(&ops, res, g, depth.saturating_add(1))?;
                    i += 1.0;
                }
                j += 1.0;
            }
            Ok(())
        };
        // Device pixels per pattern unit along each axis, and the tile.
        let (sx, sy) = (to_dev[0].hypot(to_dev[1]), to_dev[2].hypot(to_dev[3]));
        let (tw, th) = ((xs.abs() * sx).ceil(), (ys.abs() * sy).ceil());
        let tile_ok = tw.is_finite()
            && th.is_finite()
            && (1.0..=MAX_TILE_SIDE).contains(&tw)
            && (1.0..=MAX_TILE_SIDE).contains(&th)
            && tw * th * 4.0 <= self.dev.spare_bytes() as f64;
        if cells <= self.dev.replayed_cells().unwrap_or(MAX_REPLAYED_CELLS)
            || (!tile_ok && cells <= MAX_CELLS)
        {
            return replay(self, i0, i1, j0, j1);
        }
        if !tile_ok {
            return Ok(());
        }
        let (twu, thu) = (tw as u32, th as u32);
        let base = [tw / xs, 0.0, 0.0, -th / ys, 0.0, th];
        let budget = self.dev.spare_bytes();
        let mut tile = DrawDevice::new(twu, thu, base, [0.0; 4], budget)?;
        {
            let mut sub = Interp {
                doc,
                dev: &mut tile,
                active: self.active.clone(),
                fonts: std::mem::take(&mut self.fonts),
                sub_fonts: self.sub_fonts,
                codecs: self.codecs,
                masks: Vec::new(),
                planes: Planes::default(),
                soft: None,
                oc: self.oc.clone(),
                hidden: 0,
                text: self.text,
                marked: Vec::new(),
                knockouts: 0,
            };
            // The cell's content, and its neighbours' where their bounds
            // reach into the cell.
            let (cx0, cx1) = (xs.min(0.0), xs.max(0.0));
            let (cy0, cy1) = (ys.min(0.0), ys.max(0.0));
            let mut r = Ok(());
            for l in -8i32..=8 {
                let dy = f64::from(l) * ys;
                if bbox.y0 + dy >= cy1 || bbox.y1 + dy <= cy0 {
                    continue;
                }
                for k in -8i32..=8 {
                    let dx = f64::from(k) * xs;
                    if bbox.x0 + dx >= cx1 || bbox.x1 + dx <= cx0 {
                        continue;
                    }
                    let ctm = [1.0, 0.0, 0.0, 1.0, dx, dy];
                    let mut g = start(ctm);
                    if let Err(e) = sub.dev.clip_path(&cell_clip, FillRule::NonZero, &ctm) {
                        r = Err(e);
                        break;
                    }
                    g.clips = 1;
                    if let Err(e) = sub.run(&ops, res, g, depth.saturating_add(1)) {
                        r = Err(e);
                        break;
                    }
                }
            }
            self.fonts = std::mem::take(&mut sub.fonts);
            r?;
        }
        self.doc.spend(tile.take_work())?;
        let raster = Raster {
            w: twu as usize,
            h: thu as usize,
            data: std::mem::take(&mut tile.data),
            stencil: false,
            smooth: false,
            extent: (f64::from(twu), f64::from(thu)),
        };
        let cell = concat(&[xs, 0.0, 0.0, ys, 0.0, 0.0], pm);
        self.ensure_soft(None);
        self.dev.fill_tiles(&raster, &cell, alpha)
    }

    /// Run a Type 3 glyph procedure with glyph space mapped by `gm`; with
    /// `clip`, draw nothing and add the shape it paints to `clip` (page
    /// space), for text in a clipping render mode (D185).
    #[allow(clippy::too_many_arguments)]
    fn type3_glyph(
        &mut self,
        t3: &super::fonts::Type3,
        code: u32,
        gm: &Matrix,
        res: Option<&Dict>,
        depth: usize,
        gs: &GState,
        clip: Option<&mut Path>,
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
        let Some(ops) = stream_ops(doc, id, s)? else {
            return Ok(());
        };
        self.charge(work::FORM)?;
        let mut inner = gs.clone();
        inner.ctm = concat(gm, &gs.ctm);
        inner.base = inner.ctm;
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
        let r = match clip {
            None => self.run(&ops, res, inner, depth.saturating_add(1)),
            Some(out) => {
                // The paths and stencil masks the procedure paints, in
                // whatever colour: pattern fills too, as plain fills.
                inner.fill_cs = Rc::new(ColourSpace::Gray);
                inner.fill = vec![0.0];
                inner.fill_pattern = None;
                let mut shape = Shape::default();
                let r = {
                    let mut it = Interp {
                        doc,
                        dev: &mut shape,
                        active: self.active.clone(),
                        fonts: std::mem::take(&mut self.fonts),
                        sub_fonts: self.sub_fonts,
                        codecs: self.codecs,
                        masks: Vec::new(),
                        planes: Planes::default(),
                        soft: None,
                        oc: self.oc.clone(),
                        hidden: 0,
                        text: true,
                        marked: Vec::new(),
                        knockouts: 0,
                    };
                    let r = it.run(&ops, res, inner, depth.saturating_add(1));
                    self.fonts = std::mem::take(&mut it.fonts);
                    r
                };
                out.segs.extend(shape.path.segs);
                r
            }
        };
        if let Some(id) = id {
            self.active.remove(&id);
        }
        r
    }

    fn ext_gstate(&mut self, gs: &mut GState, ext: &Dict, depth: usize) {
        let doc = self.doc;
        let get = |k: &[u8]| ext.get(k).and_then(|o| doc.resolve(o).ok());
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
        if let Some(i) = get(b"RI")
            .and_then(Object::as_name)
            .and_then(Intent::from_name)
        {
            gs.set_intent(i);
        }
        if let Some(b) = blend_of(doc, ext) {
            gs.blend = b;
        }
        if let Some(sm) = ext.get(b"SMask") {
            let soft = match doc.resolve(sm) {
                Ok(Object::Name(_)) | Err(_) => None,
                Ok(_) => self.soft_mask(sm, &gs.ctm, depth),
            };
            if !same_mask(gs.soft.as_ref(), soft.as_ref()) {
                self.set_soft(soft.clone());
            }
            gs.soft = soft;
        }
    }

    /// A soft mask dictionary (§11.6.5.2), with `ctm` the CTM it was set
    /// under; kept for reuse. On a device that draws masks lazily it is
    /// not drawn yet ([`Interp::ensure_soft`]); on others it is drawn over
    /// the clip now.
    fn soft_mask(&mut self, sm: &Object, ctm: &Matrix, depth: usize) -> Option<Rc<Soft>> {
        let d = dict_of(self.doc, Some(sm))?;
        let g = d.get(b"G")?;
        let key = sm.as_ref_id().or_else(|| g.as_ref_id()).map(|id| {
            (
                id,
                ctm.map(f64::to_bits),
                sm.as_ref_id().map_or_else(|| Some(sm.clone()), |_| None),
            )
        });
        let clip = self.dev.device_area();
        if let Some((_, m)) = key
            .as_ref()
            .and_then(|k| self.masks.iter().find(|(c, _)| c == k))
        {
            if let (Some(s), Some(c)) = (m, clip) {
                s.reach.set(Some(s.reach.get().map_or(c, |r| join(r, c))));
            }
            return m.clone();
        }
        // Nothing drawn yet: only its value outside what is drawn.
        let lazy = self.dev.lazy_soft_masks();
        let want = if lazy { Some([0.0; 4]) } else { None };
        let m = self.draw_soft_mask(d, g, ctm, depth, want).map(|m| {
            Rc::new(Soft {
                sm: sm.clone(),
                ctm: *ctm,
                depth,
                drawn: RefCell::new(Drawn::Mask(Rc::new(m), u32::from(!lazy))),
                reach: std::cell::Cell::new(clip),
            })
        });
        if let Some(k) = key {
            if self.masks.len() >= MAX_CACHED_MASKS {
                self.masks.clear();
            }
            self.masks.push((k, m.clone()));
        }
        m
    }

    /// The device pixels painting `path` under `ctm` can reach: filled,
    /// or stroked in `style`; `None` when it paints nothing, or the
    /// device has no pixels.
    fn paint_bounds(
        &self,
        path: &Path,
        ctm: &Matrix,
        style: Option<&StrokeStyle>,
    ) -> Option<[f64; 4]> {
        let m = concat(ctm, &self.dev.pixel_matrix()?);
        // Anti-aliased edges, and a stroke's half width: a miter reaches
        // `miter_limit` half widths out, a square cap √2. Thin strokes
        // widen to a pixel.
        let pad = 2.0
            + style.map_or(0.0, |s| {
                let reach = if s.join == Join::Miter {
                    s.miter_limit.max(std::f64::consts::SQRT_2)
                } else {
                    std::f64::consts::SQRT_2
                };
                1.0 + s.width.abs() / 2.0 * reach * max_scale(&m)
            });
        path_bounds(path, &m, pad)
    }

    /// Make `soft` the mask the device masks with.
    fn set_soft(&mut self, soft: Option<Rc<Soft>>) {
        self.dev.set_soft_mask(soft.as_ref().and_then(|s| s.mask()));
        self.soft = soft;
    }

    /// Before painting over device pixels `need` (`None`: the whole clip),
    /// draw the soft mask in force over them if it isn't yet.
    fn ensure_soft(&mut self, need: Option<[f64; 4]>) {
        if let Some(s) = self.soft.clone()
            && self.grow_soft(&s, need)
        {
            self.dev.set_soft_mask(s.mask());
        }
    }

    /// [`Interp::ensure_soft`] for `soft`, whether or not it is in force;
    /// `true` when it was drawn again. The first time it is drawn over
    /// `need` alone. A mask that more paints reach is then drawn over all
    /// the clip reached when it was set, as it was before it was drawn
    /// lazily, and over what was drawn and `need`: drawn twice at most,
    /// unless a later, wider clip needs more.
    fn grow_soft(&mut self, soft: &Rc<Soft>, need: Option<[f64; 4]>) -> bool {
        if !self.dev.lazy_soft_masks() {
            return false;
        }
        let (Some(clip), Some(base)) = (self.dev.device_area(), self.dev.pixel_matrix()) else {
            return false;
        };
        let (have, draws) = match &*soft.drawn.borrow() {
            Drawn::Mask(m, n) => (m.parts().0, *n),
            Drawn::Failed => return false,
        };
        let doc = self.doc;
        let Some(d) = dict_of(doc, Some(&soft.sm)) else {
            return false;
        };
        let Some(g) = d.get(b"G") else {
            return false;
        };
        let mut want = need.map_or(clip, |n| meet(n, clip));
        // Beyond the BBox the mask is its outside value, drawn or not.
        if let Some([x0, y0, x1, y1]) = group_area(doc, g, &soft.ctm, &base) {
            want = meet(want, [x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0]);
        }
        let [x0, y0, x1, y1] = [
            want[0].floor(),
            want[1].floor(),
            want[2].ceil(),
            want[3].ceil(),
        ];
        let f = |v: i32| f64::from(v);
        if !(x0 < x1 && y0 < y1)
            || (draws > 0
                && f(have[0]) <= x0
                && f(have[1]) <= y0
                && f(have[2]) >= x1
                && f(have[3]) >= y1)
        {
            return false;
        }
        let target = if draws == 0 {
            [x0, y0, x1, y1]
        } else {
            let have = [f(have[0]), f(have[1]), f(have[2]), f(have[3])];
            let u = join([x0, y0, x1, y1], have);
            soft.reach.get().map_or(u, |r| join(u, r))
        };
        let m = self.draw_soft_mask(d, g, &soft.ctm, soft.depth, Some(target));
        *soft.drawn.borrow_mut() = match m {
            Some(m) => Drawn::Mask(Rc::new(m), draws.saturating_add(1)),
            None => Drawn::Failed,
        };
        true
    }

    /// The transfer function `o`, as one table for every use of an object.
    fn transfer(&mut self, o: &Object) -> Option<Rc<RefCell<Transfer>>> {
        let id = o.as_ref_id();
        if let Some((_, t)) = id.and_then(|id| self.planes.trs.iter().find(|(c, _)| *c == id)) {
            return Some(Rc::clone(t));
        }
        let t = Rc::new(RefCell::new(Transfer {
            f: Function::parse(self.doc, o)?,
            table: [u16::MAX; 256],
        }));
        if let Some(id) = id {
            if self.planes.trs.len() >= MAX_PLANES * 4 {
                self.planes.trs.clear();
            }
            self.planes.trs.push((id, Rc::clone(&t)));
        }
        Some(t)
    }

    /// Draw soft mask `d`'s group `g` into a canvas of its own: over the
    /// backdrop colour `/BC` for a luminosity mask, over nothing for an
    /// alpha mask; then take each pixel's luminosity or alpha, through the
    /// transfer function `/TR`. Only the pixels in `want` are drawn (all
    /// of them when `None`), within the clip and the group's BBox.
    fn draw_soft_mask(
        &mut self,
        d: &Dict,
        g: &Object,
        ctm: &Matrix,
        depth: usize,
        want: Option<[f64; 4]>,
    ) -> Option<Mask> {
        let doc = self.doc;
        let get = |k: &[u8]| d.get(k).and_then(|o| doc.resolve(o).ok());
        let luminosity = get(b"S").and_then(Object::as_name) != Some(b"Alpha".as_slice());
        let (w, h) = self.dev.canvas_size()?;
        let base = self.dev.pixel_matrix()?;
        let background = match get(b"BC") {
            // The backdrop colour, in the group's colour space; black when
            // not given.
            Some(Object::Array(a)) if luminosity => {
                let Ok(Object::Stream(gst)) = doc.resolve(g) else {
                    return None;
                };
                let cs = dict_of(doc, gst.dict.get(b"Group"))
                    .and_then(|gd| gd.get(b"CS"))
                    .map_or(ColourSpace::Gray, |o| ColourSpace::resolve(doc, o, None));
                let bc: Vec<f64> = a.iter().filter_map(number).collect();
                let [r, gr, b] = cs.to_device(&bc).map_or([0.0; 3], DeviceColour::to_srgb);
                [r, gr, b, 1.0]
            }
            _ if luminosity => [0.0, 0.0, 0.0, 1.0],
            _ => [0.0; 4],
        };
        // The transfer function, worked out for the levels the mask has.
        let tr = d
            .get(b"TR")
            .filter(|o| {
                doc.resolve(o).ok().and_then(Object::as_name) != Some(b"Identity".as_slice())
            })
            .and_then(|o| self.transfer(o));
        let through = |v: u8| tr.as_ref().map_or(v, |t| t.borrow_mut().level(v));
        let raw_level = |px: [u8; 4]| {
            if luminosity {
                // Opaque over the backdrop, so premultiplied is straight.
                let [r, g, b, _] = px.map(f32::from);
                (0.3 * r + 0.59 * g + 0.11 * b + 0.5) as u8
            } else {
                px[3]
            }
        };
        // The group draws nothing outside its BBox, so there the mask is
        // the backdrop's level: draw only the BBox (D89).
        let outside = through(raw_level(DrawDevice::backdrop(background)));
        // The clip can only narrow while the mask is in force, so the mask
        // is needed only inside it: draw just that area. Asked for `want`,
        // draw that, though the clip now may be narrower: it is kept for
        // later painting.
        let canvas = [0.0, 0.0, f64::from(w), f64::from(h)];
        let [ax0, ay0, ax1, ay1] = match want {
            Some(w) => meet(w, canvas),
            None => self.dev.device_area().unwrap_or(canvas),
        };
        let [ax0, ay0, ax1, ay1] = match group_area(doc, g, ctm, &base) {
            // A pixel of margin: the BBox clip's edges are anti-aliased.
            Some([bx0, by0, bx1, by1]) => [
                ax0.max(bx0 - 1.0),
                ay0.max(by0 - 1.0),
                ax1.min(bx1 + 1.0),
                ay1.min(by1 + 1.0),
            ],
            None => [ax0, ay0, ax1, ay1],
        };
        let px = |v: f64, hi: u32| v.clamp(0.0, f64::from(hi)) as u32;
        let (x0, y0) = (px(ax0.floor(), w), px(ay0.floor(), h));
        let (x1, y1) = (px(ax1.ceil(), w), px(ay1.ceil(), h));
        let (mw, mh) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        if mw == 0 || mh == 0 {
            return Some(Mask::new(0, 0, 0, 0, Vec::new()).with_outside(outside));
        }
        let shifted = [
            base[0],
            base[1],
            base[2],
            base[3],
            base[4] - f64::from(x0),
            base[5] - f64::from(y0),
        ];
        // Where the canvas holds only a window of the page (plan 3.2), so
        // does the mask: the same pixels of the same sub-canvas.
        let i = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let page = IRect::new(0, 0, i(mw), i(mh));
        let win = match self.dev.window() {
            Some([wx0, wy0, wx1, wy1]) => IRect::new(
                wx0.saturating_sub(i(x0)),
                wy0.saturating_sub(i(y0)),
                wx1.saturating_sub(i(x0)),
                wy1.saturating_sub(i(y0)),
            )
            .intersect(&page),
            None => page,
        };
        if win.is_empty() {
            return Some(
                Mask::new(0, 0, 0, 0, Vec::new())
                    .with_reach(x0, y0, mw, mh)
                    .with_outside(outside),
            );
        }
        // The group's levels: the same group drawn the same way before is
        // not drawn again, whatever its `/TR` (D207).
        let bits = |m: &Matrix| m.map(f64::to_bits);
        let key = g.as_ref_id().map(|group| {
            let mut active: Vec<ObjId> = self.active.iter().copied().collect();
            crate::sortkey::sort_by_key(&mut active, |id| crate::sortkey::id_key(*id));
            LevelKey {
                group,
                ctm: bits(ctm),
                base: bits(&shifted),
                area: [i(x0), i(y0), i(mw), i(mh)],
                window: [win.x0, win.y0, win.x1, win.y1],
                luminosity,
                background: background.map(f64::to_bits),
                depth,
                active,
            }
        });
        let hit = key.as_ref().and_then(|k| {
            let (_, l) = self.planes.levels.iter().find(|(c, _)| c == k)?;
            Some(Rc::clone(l))
        });
        let levels = match hit {
            Some(l) => l,
            None => {
                let mut sub = DrawDevice::with_window(
                    page,
                    win,
                    shifted,
                    background,
                    self.dev.spare_bytes(),
                    Vec::new(),
                )
                .ok()?;
                {
                    let mut it = Interp {
                        doc,
                        dev: &mut sub,
                        active: self.active.clone(),
                        fonts: std::mem::take(&mut self.fonts),
                        sub_fonts: self.sub_fonts,
                        codecs: self.codecs,
                        masks: Vec::new(),
                        planes: Planes::default(),
                        soft: None,
                        oc: self.oc.clone(),
                        hidden: 0,
                        text: true,
                        marked: Vec::new(),
                        knockouts: 0,
                    };
                    let r = it.form(g, None, &GState::new(*ctm), depth);
                    self.fonts = std::mem::take(&mut it.fonts);
                    r.ok()?;
                }
                self.doc.spend(sub.take_work()).ok()?;
                let mut data = Vec::new();
                data.try_reserve_exact(sub.data.len() / 4).ok()?;
                // A mask is mostly runs of one pixel: its level is worked
                // out once per run (D203).
                let px = sub.data.as_chunks::<4>().0;
                let mut i = 0;
                while let Some(rest) = px.get(i..).filter(|r| !r.is_empty()) {
                    let p = rest.first().copied().unwrap_or_default();
                    let run = rest.iter().position(|q| *q != p).unwrap_or(rest.len());
                    data.resize(data.len().saturating_add(run), raw_level(p));
                    i = i.saturating_add(run);
                }
                let l = Rc::new(Levels {
                    width: sub.width,
                    height: sub.height,
                    data,
                });
                if let Some(k) = key
                    && l.data.len() <= MAX_PLANE
                {
                    if self.planes.levels.len() >= MAX_PLANES {
                        self.planes.levels.remove(0);
                    }
                    self.planes.levels.push((k, Rc::clone(&l)));
                }
                l
            }
        };
        self.doc
            .spend((levels.data.len() as u64).saturating_mul(4))
            .ok()?;
        let mut data = Vec::new();
        data.try_reserve_exact(levels.data.len()).ok()?;
        match &tr {
            None => data.extend_from_slice(&levels.data),
            Some(_) => {
                let mut i = 0;
                while let Some(rest) = levels.data.get(i..).filter(|r| !r.is_empty()) {
                    let v = rest.first().copied().unwrap_or_default();
                    let run = super::draw::run_of(rest, v);
                    data.resize(data.len().saturating_add(run), through(v));
                    i = i.saturating_add(run);
                }
            }
        }
        let u = |v: i32| u32::try_from(v).unwrap_or(0);
        Some(
            Mask::new(
                x0.saturating_add(u(win.x0)),
                y0.saturating_add(u(win.y0)),
                levels.width,
                levels.height,
                data,
            )
            .with_reach(x0, y0, mw, mh)
            .with_outside(outside),
        )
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
        // An XObject in a hidden optional content group (D95).
        if let (Some(oc), Some(o)) = (&self.oc, s.dict.get(b"OC"))
            && !oc.visible(doc, o)
        {
            return Ok(());
        }
        let subtype = s
            .dict
            .get(b"Subtype")
            .and_then(|o| doc.resolve(o).ok())
            .and_then(Object::as_name);
        match subtype {
            Some(b"Image") => {
                // Kept on the document, so later renders reuse it at any
                // size it would be decoded the same at (D73, plan 2.9).
                let (fit, budget) = (self.fit(gs), self.dev.spare_bytes());
                let id = xo.as_ref_id();
                let intent = image::intent_of(&s.dict, gs.intent);
                let cached =
                    id.and_then(|id| self.doc.images.borrow().get(id, fit, budget, intent));
                let raster = match cached {
                    Some(r) => Some(r),
                    None => {
                        let mut used = None;
                        let r = self
                            .load_image(&s.dict, Data::Stream(s), parent, gs, &mut used)
                            .map(Arc::new);
                        if let (Some(id), Some(r), Some(u)) = (id, &r, used) {
                            self.doc.images.borrow_mut().insert(id, u, r);
                        }
                        r
                    }
                };
                let Some(r) = raster else {
                    return Ok(());
                };
                let knock = self.knockouts > 0 && self.dev.in_knockout();
                let layered =
                    (gs.blend != Blend::Normal || knock) && self.dev.begin_group(true, None);
                let res = if layered && knock {
                    // An element of a knockout group: drawn at opacity 1,
                    // composited at the graphics state's (D196).
                    let mut opaque = gs.clone();
                    opaque.fill_alpha = 1.0;
                    self.draw_image(&r, &opaque, parent, depth)
                } else {
                    self.draw_image(&r, gs, parent, depth)
                };
                if layered {
                    if knock {
                        self.dev.end_element(gs.blend, gs.fill_alpha);
                    } else {
                        self.dev.end_group(gs.blend, 1.0, None);
                    }
                }
                res
            }
            Some(b"Form") => self.form(xo, parent, gs, depth),
            _ => Ok(()),
        }
    }

    fn inline_image(
        &mut self,
        ii: &InlineImage,
        res: Option<&Dict>,
        gs: &GState,
        depth: usize,
    ) -> Result<()> {
        match self.load_image(&ii.dict, Data::Inline(&ii.data), res, gs, &mut None) {
            Some(r) => self.draw_image(&r, gs, res, depth),
            None => Ok(()),
        }
    }

    /// The device size, in pixels, of the unit square the CTM maps.
    fn fit(&self, gs: &GState) -> Option<(f64, f64)> {
        let m = concat(&gs.ctm, &self.dev.image_matrix()?);
        Some((m[0].hypot(m[1]), m[2].hypot(m[3])))
    }

    /// Decode an image within what the render limit leaves.
    fn load_image(
        &mut self,
        dict: &Dict,
        data: Data<'_>,
        res: Option<&Dict>,
        gs: &GState,
        used: &mut Option<image::Reduced>,
    ) -> Option<Raster> {
        let fit = self.fit(gs);
        // A stencil mask that paints nothing (not a pattern) isn't decoded.
        if gs.paint(false).is_none()
            && gs.fill_pattern.is_none()
            && image::is_stencil(self.doc, dict, data)
        {
            return None;
        }
        image::load(
            self.doc,
            dict,
            data,
            res,
            fit,
            self.dev.spare_bytes(),
            self.codecs,
            used,
            image::intent_of(dict, gs.intent),
        )
    }

    fn draw_image(
        &mut self,
        r: &Raster,
        gs: &GState,
        res: Option<&Dict>,
        depth: usize,
    ) -> Result<()> {
        if self.soft.is_some() {
            let mut unit = Path::default();
            unit.rect(0.0, 0.0, 1.0, 1.0);
            if let Some(need) = self.paint_bounds(&unit, &gs.ctm, None) {
                self.ensure_soft(Some(need));
            }
        }
        if r.stencil {
            match gs.paint(false) {
                Some(p) => self.dev.fill_image_mask(r, &gs.ctm, &p),
                // Painted in a pattern: the mask's pixels clip the pattern
                // (§8.9.6.2, D185).
                None => match image::stencil_path(r) {
                    Some(shape) => self.pattern(
                        Through::Fill(&shape, FillRule::NonZero),
                        gs,
                        false,
                        res,
                        depth,
                    ),
                    None => Ok(()),
                },
            }
        } else {
            self.dev.fill_image(r, &gs.ctm, gs.fill_alpha)
        }
    }

    /// Draw the page's annotations over its content.
    fn annotations(&mut self, page: &Page) -> Result<()> {
        let oc = self.oc.clone();
        self.doc
            .appearances(page, oc.as_deref(), &mut |ap, parent, m| {
                self.form(ap, parent, &GState::new(m), 0)
            })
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
        // Appearance streams often leave `/Subtype` out (#122).
        if subtype.is_some_and(|t| t != b"Form") {
            return Ok(());
        }
        let Some(ops) = stream_ops(doc, id, s)? else {
            return Ok(());
        };
        self.charge(work::FORM)?;
        let matrix = matrix_of(s.dict.get(b"Matrix").and_then(|o| doc.resolve(o).ok()));
        let mut inner = gs.clone();
        inner.ctm = concat(&matrix, &gs.ctm);
        inner.base = inner.ctm;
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
        // A transparency group (§11.6.6) is drawn into a layer of its own,
        // starting with alpha 1, Normal blending and no soft mask, and
        // then composited with the outer ones (#121, D78). A non-isolated
        // group in another blend mode is drawn isolated (stage 1).
        let group = dict_of(doc, s.dict.get(b"Group")).filter(|g| {
            g.get(b"S")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(Object::as_name)
                == Some(b"Transparency".as_slice())
        });
        let flagged = group.is_some_and(|g| {
            matches!(
                g.get(b"I").and_then(|o| doc.resolve(o).ok()),
                Some(Object::Bool(true))
            )
        });
        let knockout = group.is_some_and(|g| {
            matches!(
                g.get(b"K").and_then(|o| doc.resolve(o).ok()),
                Some(Object::Bool(true))
            )
        });
        // A group nested in a knockout group is one element of it, drawn
        // isolated like one in another blend mode (D196).
        let in_knockout = self.knockouts > 0 && self.dev.in_knockout();
        let isolated = flagged || gs.blend != Blend::Normal || in_knockout;
        // An isolated group's `/CS` is the space it blends and is shown in;
        // a non-isolated one inherits (§11.6.6, D188).
        let space = group
            .filter(|_| flagged)
            .and_then(|g| GroupSpace::of_group(doc, g, res));
        // A non-isolated group at alpha 1 in Normal blending and without a
        // soft mask composites by copying its layer back: drawn straight
        // onto the canvas, it gives the same pixels without the layer.
        // Inside it, strokes start at alpha 1 as in a layer.
        let plain = group.is_some()
            && !isolated
            && !knockout
            && gs.fill_alpha == 1.0
            && gs.soft.is_none()
            && self.dev.flattens_plain_groups();
        if plain {
            inner.stroke_alpha = 1.0;
        }
        let layered = group.is_some() && !plain && self.dev.begin_group(isolated, space.as_ref());
        let knocks = layered && knockout;
        if knocks {
            self.dev.knockout_group();
            self.knockouts = self.knockouts.saturating_add(1);
        }
        // The layer is composited over what the form's BBox reaches.
        let reach = self
            .dev
            .pixel_matrix()
            .and_then(|base| group_area(doc, xo, &gs.ctm, &base))
            .map(|[x0, y0, x1, y1]| [x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0]);
        if layered {
            inner.fill_alpha = 1.0;
            inner.stroke_alpha = 1.0;
            inner.blend = Blend::Normal;
            inner.soft = None;
            if gs.soft.is_some() {
                self.set_soft(None);
            }
        }
        if let Some(id) = id {
            self.active.insert(id);
        }
        let r = self.run(&ops, res, inner, depth.saturating_add(1));
        if let Some(id) = id {
            self.active.remove(&id);
        }
        if knocks {
            self.knockouts = self.knockouts.saturating_sub(1);
        }
        if layered {
            if let Some(s) = &gs.soft {
                self.grow_soft(s, reach);
            }
            let mask = gs.soft.as_ref().and_then(|s| s.mask());
            self.dev.end_group(gs.blend, gs.fill_alpha, mask.as_ref());
            if gs.soft.is_some() {
                self.set_soft(gs.soft.clone());
            }
        }
        r
    }
}
