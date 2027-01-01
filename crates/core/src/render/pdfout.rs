//! PDF output from the render device (#139, D152): pages drawn into a new
//! document as plain drawing commands.
//!
//! Each page is redrawn upright at its displayed size. Paths are written
//! in page space, strokes under a `cm` so their line style keeps its
//! shape, and colours in the device family they resolved to (gray, RGB or
//! CMYK). Glyphs become one form XObject each, drawn with `Do`, so text
//! is shapes. Images are Flate with PNG predictors, alpha as an `/SMask`,
//! stencil masks 1-bit `/ImageMask`s. Clips are nested `q … W n`,
//! transparency groups form XObjects with a `/Group`, and soft masks
//! luminosity `/SMask`s over a raster of the mask. Shadings and pattern
//! tiles are drawn as rasters.

use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;

use super::colour::DeviceColour;
use super::encode::{deflate_samples, png_rows};
use super::path::Seg;
use super::stroke::{Cap, Join};
use super::vector::{
    Backend, State, VectorDevice, VectorOptions, decimals_for, glyph_decimals, matrix, num,
    raster_key, samples, too_big,
};
use super::{Blend, FillRule, Mask, Paint, Path, Raster, StrokeStyle};
use crate::content::{Matrix, concat};
use crate::create::{int, name, stream};
use crate::document::{Document, OpenOptions};
use crate::error::{Error, ErrorKind, Result};
use crate::flate::deflate_zlib;
use crate::object::{Dict, Name, ObjId, Object};

/// A content stream being written: the page's, or a group's.
#[derive(Default)]
struct Out {
    buf: String,
    /// Ids of the clips this stream has open, one `q` each.
    emitted: Vec<u64>,
    /// For a group: the clips in force when it began, and the fewest in
    /// force while it was drawn.
    begin: Vec<u64>,
    min_depth: usize,
    isolated: bool,
    /// `/K true` (D196).
    knockout: bool,
}

/// An image's content key, and the colour a soft stencil is painted in.
type ImageKey = ([u8; 16], usize, usize, bool, [u64; 4]);

/// The ExtGState key: fill and stroke alpha, blend mode, soft mask.
type GsKey = (u64, u64, &'static str, u32);

/// The PDF [`Backend`]. It owns the document being built.
pub(crate) struct PdfOut {
    doc: Document,
    /// The resource dictionary every page and form shares.
    res: ObjId,
    xobjects: Vec<(String, ObjId)>,
    gstates: Vec<(String, Dict)>,
    gs_names: HashMap<GsKey, String>,
    glyphs: HashMap<*const Path, (String, Rc<Path>)>,
    /// Image name, and whether it's an `/ImageMask` painted in the fill
    /// colour.
    images: HashMap<ImageKey, (String, bool)>,
    masks: HashMap<*const Mask, (ObjId, Rc<Mask>)>,
    streams: Vec<Out>,
    bytes: usize,
    max_bytes: usize,
}

fn real(v: f64, d: u32) -> Object {
    let p = 10f64.powi(d as i32);
    Object::Real(if v.is_finite() {
        (v * p).round() / p
    } else {
        0.0
    })
}

fn dict(entries: Vec<(&str, Object)>) -> Dict {
    let mut d = Dict::new();
    for (k, v) in entries {
        d.insert(Name::from(k), v);
    }
    d
}

/// PDF path construction operators.
fn path_ops(out: &mut String, path: &Path, d: u32) {
    let pt = |out: &mut String, p: (f64, f64)| {
        num(out, p.0, d);
        out.push(' ');
        num(out, p.1, d);
        out.push(' ');
    };
    for s in &path.segs {
        match *s {
            Seg::Move(p) => {
                pt(out, p);
                out.push_str("m\n");
            }
            Seg::Line(p) => {
                pt(out, p);
                out.push_str("l\n");
            }
            Seg::Cubic(a, b, c) => {
                pt(out, a);
                pt(out, b);
                pt(out, c);
                out.push_str("c\n");
            }
            Seg::Close => out.push_str("h\n"),
        }
    }
}

/// A colour-setting operator.
fn colour_op(out: &mut String, c: DeviceColour, stroke: bool) {
    let vals: &[f64] = match &c {
        DeviceColour::Gray(g) => std::slice::from_ref(g),
        DeviceColour::Rgb(v) => v,
        DeviceColour::Cmyk(v) => v,
    };
    for v in vals {
        num(out, v.clamp(0.0, 1.0), 4);
        out.push(' ');
    }
    let op = match (c, stroke) {
        (DeviceColour::Gray(_), false) => "g",
        (DeviceColour::Gray(_), true) => "G",
        (DeviceColour::Rgb(_), false) => "rg",
        (DeviceColour::Rgb(_), true) => "RG",
        (DeviceColour::Cmyk(_), false) => "k",
        (DeviceColour::Cmyk(_), true) => "K",
    };
    out.push_str(op);
    out.push('\n');
}

fn cm(out: &mut String, m: &Matrix) {
    matrix(out, m, ' ');
    out.push_str(" cm\n");
}

impl PdfOut {
    /// `opts` are the new document's: the codecs and CID maps to carry (D237).
    fn new(max_bytes: usize, opts: OpenOptions) -> Result<PdfOut> {
        let mut doc = Document::empty(opts);
        let res = doc.add(Object::Null)?;
        Ok(PdfOut {
            doc,
            res,
            xobjects: Vec::new(),
            gstates: Vec::new(),
            gs_names: HashMap::new(),
            glyphs: HashMap::new(),
            images: HashMap::new(),
            masks: HashMap::new(),
            streams: vec![Out::default()],
            bytes: 0,
            max_bytes,
        })
    }

    /// Add a stream object, counting its bytes against the limit.
    fn add_stream(&mut self, d: Dict, bytes: Vec<u8>) -> Result<ObjId> {
        self.bytes = self.bytes.saturating_add(bytes.len());
        if self.bytes > self.max_bytes {
            return Err(too_big(self.max_bytes));
        }
        self.doc.add(stream(d, bytes))
    }

    /// A Flate stream of 8-bit samples with PNG predictors.
    fn add_samples(
        &mut self,
        mut d: Dict,
        data: &[u8],
        w: usize,
        h: usize,
        colors: usize,
    ) -> Result<ObjId> {
        let rows = png_rows(data, w, h, w.saturating_mul(colors), colors);
        d.insert(Name::from("Filter"), name("FlateDecode"));
        d.insert(
            Name::from("DecodeParms"),
            Object::Dict(dict(vec![
                ("Predictor", int(15)),
                ("Colors", int(colors)),
                ("Columns", int(w)),
                ("BitsPerComponent", int(8)),
            ])),
        );
        self.add_stream(d, deflate_samples(&rows))
    }

    fn xobject(&mut self, prefix: &str, id: ObjId) -> String {
        let n = format!("{prefix}{}", self.xobjects.len().saturating_add(1));
        self.xobjects.push((n.clone(), id));
        n
    }

    fn out(&mut self) -> &mut Out {
        if self.streams.is_empty() {
            self.streams.push(Out::default());
        }
        let i = self.streams.len().saturating_sub(1);
        #[allow(clippy::indexing_slicing)] // never empty: pushed above
        &mut self.streams[i]
    }

    /// Bring the stream's open clips in line with the first `upto` in
    /// force.
    fn sync(&mut self, st: &State, upto: usize) {
        let want = st.clips.get(..upto).unwrap_or(st.clips);
        let o = self.out();
        o.min_depth = o.min_depth.min(want.len());
        let k = o
            .emitted
            .iter()
            .zip(want)
            .take_while(|(a, c)| **a == c.id)
            .count();
        for _ in k..o.emitted.len() {
            o.buf.push_str("Q\n");
        }
        o.emitted.truncate(k);
        for c in want.get(k..).unwrap_or(&[]) {
            o.buf.push_str("q\n");
            path_ops(&mut o.buf, &c.path, 3);
            o.buf.push_str(if c.rule == FillRule::EvenOdd {
                "W* n\n"
            } else {
                "W n\n"
            });
            o.emitted.push(c.id);
        }
    }

    /// The soft mask's `/SMask` dictionary, written once.
    fn smask(&mut self, st: &State, m: &Rc<Mask>) -> Result<ObjId> {
        let key = Rc::as_ptr(m);
        if let Some((id, _)) = self.masks.get(&key) {
            return Ok(*id);
        }
        let ([x0, y0, x1, y1], data, outside) = m.parts();
        let (w, h) = st.size;
        let mut content = String::new();
        if outside > 0 {
            num(&mut content, f64::from(outside) / 255.0, 4);
            content.push_str(" g\n0 0 ");
            num(&mut content, w, 3);
            content.push(' ');
            num(&mut content, h, 3);
            content.push_str(" re f\n");
        }
        let mut xo = Dict::new();
        let (mw, mh) = (
            usize::try_from(x1.saturating_sub(x0)).unwrap_or(0),
            usize::try_from(y1.saturating_sub(y0)).unwrap_or(0),
        );
        if mw > 0 && mh > 0 {
            let d = dict(vec![
                ("Type", name("XObject")),
                ("Subtype", name("Image")),
                ("Width", int(mw)),
                ("Height", int(mh)),
                ("ColorSpace", name("DeviceGray")),
                ("BitsPerComponent", int(8)),
            ]);
            let im = self.add_samples(d, data, mw, mh, 1)?;
            xo.insert(Name::from("Im"), Object::Ref(im));
            let (fw, fh) = (mw as f64, mh as f64);
            let place = concat(
                &[fw, 0.0, 0.0, -fh, f64::from(x0), f64::from(y0) + fh],
                &st.mask_matrix,
            );
            content.push_str("q\n");
            cm(&mut content, &place);
            content.push_str("/Im Do\nQ\n");
        }
        let form = dict(vec![
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            (
                "BBox",
                Object::Array(vec![int(0), int(0), real(w, 3), real(h, 3)]),
            ),
            (
                "Group",
                Object::Dict(dict(vec![
                    ("Type", name("Group")),
                    ("S", name("Transparency")),
                    ("CS", name("DeviceGray")),
                ])),
            ),
            (
                "Resources",
                Object::Dict(dict(vec![("XObject", Object::Dict(xo))])),
            ),
            ("Filter", name("FlateDecode")),
        ]);
        let g = self.add_stream(form, deflate_zlib(content.as_bytes()))?;
        let id = self.doc.add(Object::Dict(dict(vec![
            ("Type", name("Mask")),
            ("S", name("Luminosity")),
            ("G", Object::Ref(g)),
        ])))?;
        self.masks.insert(key, (id, Rc::clone(m)));
        Ok(id)
    }

    /// The name of an ExtGState with these values, or `None` for the
    /// defaults.
    fn gstate(
        &mut self,
        fill: f64,
        stroke: f64,
        blend: Blend,
        mask: Option<ObjId>,
        group_mask: bool,
    ) -> Option<String> {
        let (fill, stroke) = (fill.clamp(0.0, 1.0), stroke.clamp(0.0, 1.0));
        if fill >= 1.0 && stroke >= 1.0 && blend == Blend::Normal && mask.is_none() {
            return None;
        }
        let key = (
            fill.to_bits(),
            stroke.to_bits(),
            blend.name(),
            mask.map_or(0, |m| m.num),
        );
        if let Some(n) = self.gs_names.get(&key) {
            return Some(n.clone());
        }
        let n = format!("GS{}", self.gstates.len().saturating_add(1));
        let mut d = dict(vec![
            ("Type", name("ExtGState")),
            ("ca", real(fill, 4)),
            ("CA", real(stroke, 4)),
        ]);
        if blend != Blend::Normal {
            d.insert(Name::from("BM"), name(blend.name()));
        }
        match mask {
            Some(m) => {
                d.insert(Name::from("SMask"), Object::Ref(m));
            }
            None if group_mask => {
                d.insert(Name::from("SMask"), name("None"));
            }
            None => {}
        }
        self.gstates.push((n.clone(), d));
        self.gs_names.insert(key, n.clone());
        Some(n)
    }

    /// Start a drawing: clips synced, `q`, and the ExtGState for the
    /// alphas and the soft mask in force.
    fn begin(&mut self, st: &State, fill: f64, stroke: f64) -> Result<()> {
        let mask = match st.soft {
            Some(m) => Some(self.smask(st, m)?),
            None => None,
        };
        self.sync(st, st.clips.len());
        let gs = self.gstate(fill, stroke, Blend::Normal, mask, false);
        let o = self.out();
        o.buf.push_str("q\n");
        if let Some(n) = gs {
            let _ = writeln!(o.buf, "/{n} gs");
        }
        Ok(())
    }

    fn end(&mut self) -> Result<()> {
        self.out().buf.push_str("Q\n");
        let held: usize = self.streams.iter().map(|o| o.buf.len()).sum();
        if self.bytes.saturating_add(held) > self.max_bytes {
            return Err(too_big(self.max_bytes));
        }
        Ok(())
    }

    /// Write an image XObject for `img` once; its name, and whether it is
    /// an `/ImageMask` (painted in the fill colour).
    fn image_obj(
        &mut self,
        img: &Raster,
        stencil: Option<&Paint>,
    ) -> Result<Option<(String, bool)>> {
        let binary = img.stencil && img.data.iter().all(|v| *v == 0 || *v == 255);
        let colour_key = match (img.stencil, stencil) {
            (true, None) => return Ok(None),
            (true, Some(p)) if !binary => {
                let mut k = [u64::MAX; 4];
                let v: &[f64] = match &p.colour {
                    DeviceColour::Gray(g) => std::slice::from_ref(g),
                    DeviceColour::Rgb(v) => v,
                    DeviceColour::Cmyk(v) => v,
                };
                for (slot, x) in k.iter_mut().zip(v) {
                    *slot = x.to_bits();
                }
                k
            }
            _ => [0; 4],
        };
        let (h16, w, h, s) = raster_key(img);
        let key = (h16, w, h, s, colour_key);
        if let Some(v) = self.images.get(&key) {
            return Ok(Some(v.clone()));
        }
        let base = |w: usize, h: usize, bpc: u8| {
            dict(vec![
                ("Type", name("XObject")),
                ("Subtype", name("Image")),
                ("Width", int(w)),
                ("Height", int(h)),
                ("BitsPerComponent", int(bpc)),
            ])
        };
        let gray = |w: usize, h: usize| {
            let mut d = base(w, h, 8);
            d.insert(Name::from("ColorSpace"), name("DeviceGray"));
            d
        };
        let (id, is_mask) = if binary {
            // 1-bit, 0 where it paints (the default `/Decode [0 1]`).
            let row = w.div_ceil(8);
            let mut bits = vec![0xffu8; row.saturating_mul(h)];
            for (y, line) in img.data.chunks(w.max(1)).enumerate() {
                for (x, v) in line.iter().enumerate() {
                    if *v >= 128
                        && let Some(b) = bits.get_mut(y.saturating_mul(row).saturating_add(x / 8))
                    {
                        *b &= !(0x80u8 >> (x % 8));
                    }
                }
            }
            let mut d = base(w, h, 1);
            d.insert(Name::from("ImageMask"), Object::Bool(true));
            d.insert(Name::from("Filter"), name("FlateDecode"));
            (self.add_stream(d, deflate_zlib(&bits))?, true)
        } else if img.stencil {
            // Coverage that isn't all-or-nothing: one pixel of the paint's
            // colour, with the coverage as its soft mask.
            let p = stencil.map_or(DeviceColour::Gray(0.0), |p| p.colour);
            let sm = self.add_samples(gray(w, h), &img.data, w, h, 1)?;
            let (cs, px): (&str, Vec<u8>) = match p {
                DeviceColour::Gray(g) => {
                    ("DeviceGray", vec![(g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8])
                }
                DeviceColour::Rgb(v) => (
                    "DeviceRGB",
                    v.iter()
                        .map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
                        .collect(),
                ),
                DeviceColour::Cmyk(v) => (
                    "DeviceCMYK",
                    v.iter()
                        .map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
                        .collect(),
                ),
            };
            let mut d = base(1, 1, 8);
            d.insert(Name::from("ColorSpace"), name(cs));
            d.insert(Name::from("SMask"), Object::Ref(sm));
            (self.add_stream(d, px)?, false)
        } else {
            let s = samples(img);
            let n = usize::from(s.channels);
            let mut d = base(w, h, 8);
            d.insert(
                Name::from("ColorSpace"),
                name(if n == 1 { "DeviceGray" } else { "DeviceRGB" }),
            );
            if img.smooth {
                d.insert(Name::from("Interpolate"), Object::Bool(true));
            }
            if let Some(a) = &s.alpha {
                let sm = self.add_samples(gray(w, h), a, w, h, 1)?;
                d.insert(Name::from("SMask"), Object::Ref(sm));
            }
            (self.add_samples(d, &s.colour, w, h, n)?, false)
        };
        let n = self.xobject("Im", id);
        self.images.insert(key, (n.clone(), is_mask));
        Ok(Some((n, is_mask)))
    }

    /// Finish the page: close its clips and write its content stream.
    fn finish_page(&mut self, w: f64, h: f64) -> Result<(ObjId, Dict)> {
        // Groups left open are drawn as they are.
        while self.streams.len() > 1 {
            let mut o = self.streams.pop().unwrap_or_default();
            for _ in 0..o.emitted.len() {
                o.buf.push_str("Q\n");
            }
            let n = self.group_form(o, w, h)?;
            let p = self.out();
            for _ in 0..p.emitted.len() {
                p.buf.push_str("Q\n");
            }
            p.emitted.clear();
            let _ = writeln!(p.buf, "/{n} Do");
        }
        let mut o = std::mem::take(self.out());
        for _ in 0..o.emitted.len() {
            o.buf.push_str("Q\n");
        }
        let content = self.add_stream(
            dict(vec![("Filter", name("FlateDecode"))]),
            deflate_zlib(o.buf.as_bytes()),
        )?;
        let pd = dict(vec![
            ("Type", name("Page")),
            (
                "MediaBox",
                Object::Array(vec![int(0), int(0), real(w, 3), real(h, 3)]),
            ),
            ("Resources", Object::Ref(self.res)),
            ("Contents", Object::Ref(content)),
        ]);
        let id = self.doc.add(Object::Null)?;
        Ok((id, pd))
    }

    /// A group's content as a form XObject; its name.
    fn group_form(&mut self, o: Out, w: f64, h: f64) -> Result<String> {
        let mut g = dict(vec![
            ("Type", name("Group")),
            ("S", name("Transparency")),
            ("I", Object::Bool(o.isolated)),
        ]);
        if o.knockout {
            g.insert(Name::from("K"), Object::Bool(true));
        }
        let d = dict(vec![
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            (
                "BBox",
                Object::Array(vec![int(0), int(0), real(w, 3), real(h, 3)]),
            ),
            ("Group", Object::Dict(g)),
            ("Resources", Object::Ref(self.res)),
            ("Filter", name("FlateDecode")),
        ]);
        let id = self.add_stream(d, deflate_zlib(o.buf.as_bytes()))?;
        Ok(self.xobject("Fm", id))
    }

    /// The finished document.
    fn finish(mut self, leaves: Vec<(ObjId, Dict)>) -> Result<Document> {
        let mut xo = Dict::new();
        for (n, id) in std::mem::take(&mut self.xobjects) {
            xo.insert(Name::from(n.as_str()), Object::Ref(id));
        }
        let mut gs = Dict::new();
        for (n, d) in std::mem::take(&mut self.gstates) {
            gs.insert(Name::from(n.as_str()), Object::Dict(d));
        }
        let mut res = Dict::new();
        if !xo.is_empty() {
            res.insert(Name::from("XObject"), Object::Dict(xo));
        }
        if !gs.is_empty() {
            res.insert(Name::from("ExtGState"), Object::Dict(gs));
        }
        self.doc.set(self.res, Object::Dict(res));
        crate::merge::build_tree(&mut self.doc, leaves)?;
        Ok(self.doc)
    }
}

impl Backend for PdfOut {
    fn fill(&mut self, st: &State, path: &Path, rule: FillRule, paint: &Paint) -> Result<()> {
        self.begin(st, paint.alpha, 1.0)?;
        let o = self.out();
        colour_op(&mut o.buf, paint.colour, false);
        path_ops(&mut o.buf, path, 3);
        o.buf.push_str(if rule == FillRule::EvenOdd {
            "f*\n"
        } else {
            "f\n"
        });
        self.end()
    }

    fn stroke(
        &mut self,
        st: &State,
        path: &Path,
        m: &Matrix,
        style: &StrokeStyle,
        paint: &Paint,
    ) -> Result<()> {
        self.begin(st, 1.0, paint.alpha)?;
        let o = self.out();
        let b = &mut o.buf;
        colour_op(b, paint.colour, true);
        cm(b, m);
        let d = decimals_for(m);
        let w = style.width.abs();
        num(b, if w.is_finite() { w } else { 0.0 }, d.saturating_add(1));
        b.push_str(" w\n");
        match style.cap {
            Cap::Butt => {}
            Cap::Round => b.push_str("1 J\n"),
            Cap::Square => b.push_str("2 J\n"),
        }
        match style.join {
            Join::Miter => {
                if style.miter_limit != 10.0 {
                    num(b, style.miter_limit.max(1.0), 3);
                    b.push_str(" M\n");
                }
            }
            Join::Round => b.push_str("1 j\n"),
            Join::Bevel => b.push_str("2 j\n"),
        }
        if style.dash.iter().any(|v| *v > 0.0) && style.dash.iter().all(|v| *v >= 0.0) {
            b.push('[');
            for (i, v) in style.dash.iter().enumerate() {
                if i > 0 {
                    b.push(' ');
                }
                num(b, *v, d.saturating_add(1));
            }
            b.push_str("] ");
            num(b, style.phase, d.saturating_add(1));
            b.push_str(" d\n");
        }
        path_ops(b, path, d);
        b.push_str("S\n");
        self.end()
    }

    fn glyph(
        &mut self,
        st: &State,
        outline: &Rc<Path>,
        m: &Matrix,
        paint: &Paint,
    ) -> Result<usize> {
        let key = Rc::as_ptr(outline);
        let mut written = 0;
        let n = match self.glyphs.get(&key) {
            Some((n, _)) => n.clone(),
            None => {
                let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                for s in &outline.segs {
                    let pts: &[(f64, f64)] = match s {
                        Seg::Move(p) | Seg::Line(p) => std::slice::from_ref(p),
                        Seg::Cubic(a, c, d) => &[*a, *c, *d],
                        Seg::Close => &[],
                    };
                    for p in pts {
                        b = [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)];
                    }
                }
                if b[0] > b[2] {
                    return Ok(0);
                }
                let dp = glyph_decimals(outline);
                let mut content = String::new();
                path_ops(&mut content, outline, dp);
                content.push_str("f\n");
                let d = dict(vec![
                    ("Type", name("XObject")),
                    ("Subtype", name("Form")),
                    (
                        "BBox",
                        Object::Array(vec![
                            real(b[0].floor(), dp),
                            real(b[1].floor(), dp),
                            real(b[2].ceil(), dp),
                            real(b[3].ceil(), dp),
                        ]),
                    ),
                    ("Filter", name("FlateDecode")),
                ]);
                let id = self.add_stream(d, deflate_zlib(content.as_bytes()))?;
                let n = self.xobject("G", id);
                self.glyphs.insert(key, (n.clone(), Rc::clone(outline)));
                written = outline.segs.len();
                n
            }
        };
        self.begin(st, paint.alpha, 1.0)?;
        let o = self.out();
        colour_op(&mut o.buf, paint.colour, false);
        cm(&mut o.buf, m);
        let _ = writeln!(o.buf, "/{n} Do");
        self.end()?;
        Ok(written)
    }

    fn image(
        &mut self,
        st: &State,
        img: &Raster,
        m: &Matrix,
        alpha: f64,
        stencil: Option<&Paint>,
    ) -> Result<()> {
        let Some((n, is_mask)) = self.image_obj(img, stencil)? else {
            return Ok(());
        };
        self.begin(st, alpha, 1.0)?;
        let o = self.out();
        if is_mask && let Some(p) = stencil {
            colour_op(&mut o.buf, p.colour, false);
        }
        let (w, h) = (img.w as f64, img.h as f64);
        cm(&mut o.buf, &concat(&[w, 0.0, 0.0, -h, 0.0, h], m));
        let _ = writeln!(o.buf, "/{n} Do");
        self.end()
    }

    fn begin_group(&mut self, st: &State, isolated: bool) {
        self.streams.push(Out {
            begin: st.clips.iter().map(|c| c.id).collect(),
            min_depth: st.clips.len(),
            isolated,
            ..Out::default()
        });
    }

    fn knockout_group(&mut self) {
        if self.streams.len() > 1
            && let Some(o) = self.streams.last_mut()
        {
            o.knockout = true;
        }
    }

    fn end_group(
        &mut self,
        st: &State,
        blend: Blend,
        alpha: f64,
        mask: Option<&Rc<Mask>>,
    ) -> Result<()> {
        if self.streams.len() < 2 {
            return Ok(());
        }
        let Some(mut o) = self.streams.pop() else {
            return Ok(());
        };
        for _ in 0..o.emitted.len() {
            o.buf.push_str("Q\n");
        }
        // The group is clipped where every clip in force at its start and
        // end, and all through it, applies.
        let k = o
            .begin
            .iter()
            .zip(st.clips)
            .take_while(|(a, c)| **a == c.id)
            .count()
            .min(o.min_depth);
        let (w, h) = st.size;
        let n = self.group_form(o, w, h)?;
        let mask = match mask {
            Some(m) => Some(self.smask(st, m)?),
            None => None,
        };
        self.sync(st, k);
        let gs = self.gstate(alpha, alpha, blend, mask, true);
        let p = self.out();
        p.buf.push_str("q\n");
        if let Some(g) = gs {
            let _ = writeln!(p.buf, "/{g} gs");
        }
        let _ = writeln!(p.buf, "/{n} Do");
        self.end()
    }
}

impl Document {
    /// Pages `pages` (0-based, in that order, repeats allowed) drawn into a
    /// new document as plain drawing commands (D152): each page upright at
    /// its displayed size (the CropBox, after `/Rotate`, scaled by
    /// `/UserUnit`), with no fonts, annotations, forms or other structure.
    /// Text becomes glyph shapes; shadings, tiling patterns drawn as tiles
    /// and soft masks become rasters at [`VectorOptions::raster_dpi`];
    /// images are re-encoded losslessly. Glyphs and images drawn more than
    /// once are written once.
    pub fn pages_to_pdf(&self, pages: &[usize], opts: &VectorOptions) -> Result<Document> {
        let _op = self.operation();
        if pages.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidArgument,
                "no pages given".to_owned(),
            ));
        }
        let carried = OpenOptions {
            codecs: opts.codecs.clone(),
            cid_maps: self.cid_maps().clone(),
            ..OpenOptions::default()
        };
        let mut w = PdfOut::new(opts.max_bytes, carried)?;
        let mut fonts = super::interp::FontCache::default();
        let mut leaves = Vec::with_capacity(pages.len());
        let mut next_id = 1;
        for &i in pages {
            // Each page is an operation of its own for `Limits::max_work`.
            self.reset_work();
            let (page, to_disp, (pw, ph)) = super::vector_page(self, i, opts)?;
            let mut dev = VectorDevice::new(
                w,
                to_disp,
                (pw, ph),
                true,
                opts.raster_dpi,
                opts.max_bytes,
                next_id,
            );
            let r = super::interp::run_page(
                self,
                &page,
                &mut dev,
                &opts.fonts,
                &mut fonts,
                opts.annotations,
                &opts.codecs,
                &opts.layers,
                true,
            );
            next_id = dev.next_id();
            let err = dev.err.take();
            w = dev.b;
            r?;
            if let Some(e) = err {
                return Err(e);
            }
            leaves.push(w.finish_page(pw, ph)?);
        }
        w.finish(leaves)
    }
}
