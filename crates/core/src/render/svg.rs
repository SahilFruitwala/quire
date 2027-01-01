//! SVG output (#144, D152): a page as an SVG document.
//!
//! Paths become `<path>` elements in displayed-page points, y down, with
//! colours converted to sRGB. Glyphs are written once each as outlines in
//! `<defs>` and drawn with `<use>`, so text is shapes, not text. Images
//! are PNG `data:` URIs, written once each however often they're drawn.
//! Clips are chained `<clipPath>`s, soft masks `<mask>`s over a raster of
//! the mask, and transparency groups `<g>` with `opacity` and
//! `mix-blend-mode`. Shadings and pattern tiles are drawn as rasters.
//!
//! With [`VectorOptions::selectable_text`], the page's text ([`crate::text`])
//! follows as invisible `<text>` over the drawing: one element a line, in
//! reading order, and one `<tspan>` a word, stretched to the word's width.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

use super::encode::png;
use super::path::Seg;
use super::stroke::{Cap, Join};
use super::vector::{
    Backend, State, VectorDevice, VectorOptions, decimals_for, glyph_decimals, matrix, num,
    raster_key, samples, too_big,
};
use super::{Blend, FillRule, Mask, Paint, Path, Raster, StrokeStyle};
use crate::content::{Matrix, concat};
use crate::document::Document;
use crate::error::Result;
use crate::text::html::escape;
use crate::text::{TextLine, TextPage};

/// A body being written: the page's, or an open group's.
#[derive(Default)]
struct Level {
    body: String,
    /// The clip and mask of the open wrapper `<g>`, if one is open.
    wrap: Option<(u64, u32)>,
    isolated: bool,
}

/// An image's content key, and the colour a stencil is painted in.
type ImageKey = ([u8; 16], usize, usize, bool, [u8; 3]);

/// The SVG [`Backend`].
pub(crate) struct Svg {
    defs: String,
    levels: Vec<Level>,
    glyphs: HashMap<*const Path, (u32, Rc<Path>)>,
    images: HashMap<ImageKey, u32>,
    masks: HashMap<*const Mask, (u32, Rc<Mask>)>,
    clips: HashSet<u64>,
    next: u32,
    max_bytes: usize,
    /// The invisible text, which goes after the drawing.
    text: String,
}

impl Svg {
    fn new(max_bytes: usize) -> Svg {
        Svg {
            defs: String::new(),
            levels: vec![Level::default()],
            glyphs: HashMap::new(),
            images: HashMap::new(),
            masks: HashMap::new(),
            clips: HashSet::new(),
            next: 1,
            max_bytes,
            text: String::new(),
        }
    }

    fn id(&mut self) -> u32 {
        let n = self.next;
        self.next = self.next.saturating_add(1);
        n
    }

    fn check(&self) -> Result<()> {
        let body: usize = self.levels.iter().map(|l| l.body.len()).sum();
        let other = self.defs.len().saturating_add(self.text.len());
        if other.saturating_add(body) > self.max_bytes {
            return Err(too_big(self.max_bytes));
        }
        Ok(())
    }

    fn level(&mut self) -> &mut Level {
        if self.levels.is_empty() {
            self.levels.push(Level::default());
        }
        let i = self.levels.len().saturating_sub(1);
        // Never empty: pushed above.
        #[allow(clippy::indexing_slicing)]
        &mut self.levels[i]
    }

    /// Define the mask once, and return its id.
    fn mask_id(&mut self, st: &State, m: &Rc<Mask>) -> u32 {
        let key = Rc::as_ptr(m);
        if let Some((id, _)) = self.masks.get(&key) {
            return *id;
        }
        let id = self.id();
        let ([x0, y0, x1, y1], data, outside) = m.parts();
        let (w, h) = st.size;
        let d = &mut self.defs;
        let _ = write!(
            d,
            "<mask id=\"m{id}\" maskUnits=\"userSpaceOnUse\" x=\"0\" y=\"0\" width=\""
        );
        num(d, w, 3);
        d.push_str("\" height=\"");
        num(d, h, 3);
        d.push_str("\">");
        let mm = st.mask_matrix;
        if outside > 0 {
            // Everywhere but the mask's rectangle.
            d.push_str("<path fill=\"#fff\" fill-rule=\"evenodd\" fill-opacity=\"");
            num(d, f64::from(outside) / 255.0, 3);
            d.push_str("\" d=\"M0 0H");
            num(d, w, 3);
            d.push('V');
            num(d, h, 3);
            d.push_str("H0Z");
            let corner =
                |x: i32, y: i32| crate::content::transform(&mm, f64::from(x), f64::from(y));
            for (i, (x, y)) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
                .into_iter()
                .enumerate()
            {
                let (px, py) = corner(x, y);
                d.push(if i == 0 { 'M' } else { 'L' });
                num(d, px, 3);
                d.push(' ');
                num(d, py, 3);
            }
            d.push_str("Z\"/>");
        }
        let (mw, mh) = (
            u32::try_from(x1.saturating_sub(x0)).unwrap_or(0),
            u32::try_from(y1.saturating_sub(y0)).unwrap_or(0),
        );
        if mw > 0 && mh > 0 {
            // White, with the mask's level as alpha: the same mask whether
            // a viewer reads luminance or alpha.
            let mut ga = Vec::with_capacity(data.len().saturating_mul(2));
            for v in data {
                ga.extend_from_slice(&[255, *v]);
            }
            let im = concat(&[1.0, 0.0, 0.0, 1.0, f64::from(x0), f64::from(y0)], &mm);
            let _ = write!(
                d,
                "<image width=\"{mw}\" height=\"{mh}\" preserveAspectRatio=\"none\" transform=\"matrix("
            );
            matrix(d, &im, ' ');
            d.push_str(")\" xlink:href=\"data:image/png;base64,");
            base64(d, &png(&ga, mw, mh, 4));
            d.push_str("\"/>");
        }
        d.push_str("</mask>");
        self.masks.insert(key, (id, Rc::clone(m)));
        id
    }

    /// Define every clip in force, and open the wrapper `<g>` that applies
    /// the innermost clip and the soft mask, closing one that doesn't fit.
    fn enter(&mut self, st: &State) -> &mut String {
        let mut parent = None;
        for c in st.clips {
            if self.clips.insert(c.id) {
                let d = &mut self.defs;
                let _ = write!(d, "<clipPath id=\"c{}\"", c.id);
                if let Some(p) = parent {
                    let _ = write!(d, " clip-path=\"url(#c{p})\"");
                }
                d.push_str("><path d=\"");
                path_data(d, &c.path, 3);
                d.push('"');
                if c.rule == FillRule::EvenOdd {
                    d.push_str(" clip-rule=\"evenodd\"");
                }
                d.push_str("/></clipPath>");
            }
            parent = Some(c.id);
        }
        let clip = st.clips.last().map_or(0, |c| c.id);
        let mask = match st.soft {
            Some(m) => self.mask_id(st, m),
            None => 0,
        };
        let want = (clip != 0 || mask != 0).then_some((clip, mask));
        let lv = self.level();
        if lv.wrap != want {
            if lv.wrap.is_some() {
                lv.body.push_str("</g>");
            }
            if let Some((c, m)) = want {
                lv.body.push_str("<g");
                if c != 0 {
                    let _ = write!(lv.body, " clip-path=\"url(#c{c})\"");
                }
                if m != 0 {
                    let _ = write!(lv.body, " mask=\"url(#m{m})\"");
                }
                lv.body.push('>');
            }
            lv.wrap = want;
        }
        &mut lv.body
    }

    fn close_wrap(lv: &mut Level) {
        if lv.wrap.take().is_some() {
            lv.body.push_str("</g>");
        }
    }

    /// The page's text, invisible, over what is drawn.
    fn text_layer(&mut self, page: &TextPage) -> Result<()> {
        for l in page.lines() {
            self.text_line(l)?;
        }
        if !self.text.is_empty() {
            self.text.insert_str(0, "<style>.quire-text ::selection{fill:none;background:rgba(0,90,255,.3)}</style><g class=\"quire-text\" fill-opacity=\"0\" font-family=\"sans-serif\">");
            self.text.push_str("</g>");
        }
        self.check()
    }

    /// A `<text>` for a line, with a `<tspan>` for each word: where it
    /// starts on the line's direction, on the baseline, and as long as it
    /// is on the page.
    fn text_line(&mut self, l: &TextLine) -> Result<()> {
        let upright = (l.dir.0 - 1.0).abs() <= 1e-6 && l.dir.1.abs() <= 1e-6;
        let d = if upright { (1.0, 0.0) } else { l.dir };
        // Along the line, and across it towards the next one.
        let along = |p: (f64, f64)| p.0 * d.0 + p.1 * d.1;
        let across = |p: (f64, f64)| p.1 * d.0 - p.0 * d.1;
        let size = l.chars.iter().fold(0.0, |s, c| c.size.max(s));
        let mut open = false;
        for word in l.chars.split(|c| c.c.is_whitespace()) {
            // XML has no place for U+FFFE and U+FFFF (control characters
            // are gone already).
            let text: String = word
                .iter()
                .map(|c| c.c)
                .filter(|c| !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
                .collect();
            let Some(first) = word.first().filter(|_| !text.is_empty()) else {
                continue;
            };
            let (mut x0, mut x1, mut own) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
            for c in word {
                own = own.max(c.size);
                for p in c.quad {
                    x0 = x0.min(along(p));
                    x1 = x1.max(along(p));
                }
            }
            let y = if l.vertical {
                // Vertical glyphs stand upright in their column: a fifth
                // of the size in from the side the next column is on.
                let side = first.quad.map(across);
                side.into_iter().fold(f64::NEG_INFINITY, f64::max) - 0.2 * first.size
            } else {
                across(first.origin)
            };
            let out = &mut self.text;
            if open {
                out.push(' ');
            } else {
                out.push_str("<text");
                if !upright {
                    out.push_str(" transform=\"matrix(");
                    matrix(out, &[d.0, d.1, -d.1, d.0, 0.0, 0.0], ' ');
                    out.push_str(")\"");
                }
                attribute(out, "font-size", size);
                out.push('>');
                open = true;
            }
            out.push_str("<tspan");
            attribute(out, "x", x0);
            attribute(out, "y", y);
            let width = x1 - x0;
            if width > 0.0 && width.is_finite() {
                attribute(out, "textLength", width);
                out.push_str(" lengthAdjust=\"spacingAndGlyphs\"");
            }
            if (own - size).abs() > 0.01 {
                attribute(out, "font-size", own);
            }
            out.push('>');
            escape(out, &text);
            out.push_str("</tspan>");
            self.check()?;
        }
        if open {
            self.text.push_str("</text>");
        }
        Ok(())
    }

    /// The document: everything written, groups left open closed.
    fn finish(mut self, w: f64, h: f64) -> String {
        while self.levels.len() > 1 {
            if let Some(mut lv) = self.levels.pop() {
                Svg::close_wrap(&mut lv);
                let parent = self.level();
                Svg::close_wrap(parent);
                parent.body.push_str("<g>");
                parent.body.push_str(&lv.body);
                parent.body.push_str("</g>");
            }
        }
        let mut lv = self.levels.pop().unwrap_or_default();
        Svg::close_wrap(&mut lv);
        let mut out = String::with_capacity(
            self.defs
                .len()
                .saturating_add(lv.body.len())
                .saturating_add(self.text.len())
                .saturating_add(300),
        );
        out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" version=\"1.1\" width=\"");
        num(&mut out, w, 3);
        out.push_str("pt\" height=\"");
        num(&mut out, h, 3);
        out.push_str("pt\" viewBox=\"0 0 ");
        num(&mut out, w, 3);
        out.push(' ');
        num(&mut out, h, 3);
        out.push_str("\">\n");
        if !self.defs.is_empty() {
            out.push_str("<defs>");
            out.push_str(&self.defs);
            out.push_str("</defs>\n");
        }
        out.push_str(&lv.body);
        out.push_str(&self.text);
        out.push_str("\n</svg>\n");
        out
    }
}

/// ` name="v"`, to a thousandth.
fn attribute(out: &mut String, name: &str, v: f64) {
    let _ = write!(out, " {name}=\"");
    num(out, v, 3);
    out.push('"');
}

/// `#rrggbb` for a paint's colour.
fn colour(out: &mut String, p: &Paint) {
    let [r, g, b] = p.colour.to_srgb().map(|v| (v * 255.0 + 0.5) as u8);
    let _ = write!(out, "#{r:02x}{g:02x}{b:02x}");
}

/// ` name="alpha"` when the alpha isn't 1.
fn opacity(out: &mut String, name: &str, a: f64) {
    if a < 1.0 {
        let _ = write!(out, " {name}=\"");
        num(out, a.max(0.0), 3);
        out.push('"');
    }
}

/// SVG path data.
fn path_data(out: &mut String, path: &Path, d: u32) {
    let pt = |out: &mut String, p: (f64, f64)| {
        num(out, p.0, d);
        out.push(' ');
        num(out, p.1, d);
    };
    for s in &path.segs {
        match *s {
            Seg::Move(p) => {
                out.push('M');
                pt(out, p);
            }
            Seg::Line(p) => {
                out.push('L');
                pt(out, p);
            }
            Seg::Cubic(a, b, c) => {
                out.push('C');
                pt(out, a);
                out.push(' ');
                pt(out, b);
                out.push(' ');
                pt(out, c);
            }
            Seg::Close => out.push('Z'),
        }
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 (RFC 4648, padded).
fn base64(out: &mut String, data: &[u8]) {
    out.reserve(data.len().div_ceil(3).saturating_mul(4));
    let ch = |i: u32| char::from(B64.get((i & 63) as usize).copied().unwrap_or(b'A'));
    for c in data.chunks(3) {
        let b = |i: usize| u32::from(c.get(i).copied().unwrap_or(0));
        let n = (b(0) << 16) | (b(1) << 8) | b(2);
        out.push(ch(n >> 18));
        out.push(ch(n >> 12));
        out.push(if c.len() > 1 { ch(n >> 6) } else { '=' });
        out.push(if c.len() > 2 { ch(n) } else { '=' });
    }
}

/// The CSS name of a blend mode: `ColorDodge` → `color-dodge`.
fn css_blend(b: Blend) -> String {
    let mut s = String::new();
    for (i, c) in b.name().chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            s.push('-');
        }
        s.push(c.to_ascii_lowercase());
    }
    s
}

impl Backend for Svg {
    fn fill(&mut self, st: &State, path: &Path, rule: FillRule, paint: &Paint) -> Result<()> {
        let out = self.enter(st);
        out.push_str("<path d=\"");
        path_data(out, path, 3);
        out.push_str("\" fill=\"");
        colour(out, paint);
        out.push('"');
        opacity(out, "fill-opacity", paint.alpha);
        if rule == FillRule::EvenOdd {
            out.push_str(" fill-rule=\"evenodd\"");
        }
        out.push_str("/>");
        self.check()
    }

    fn stroke(
        &mut self,
        st: &State,
        path: &Path,
        m: &Matrix,
        style: &StrokeStyle,
        paint: &Paint,
    ) -> Result<()> {
        let out = self.enter(st);
        out.push_str("<path d=\"");
        path_data(out, path, decimals_for(m));
        out.push_str("\" transform=\"matrix(");
        matrix(out, m, ' ');
        out.push_str(")\" fill=\"none\" stroke=\"");
        colour(out, paint);
        out.push('"');
        opacity(out, "stroke-opacity", paint.alpha);
        let w = style.width.abs();
        if w > 0.0 && w.is_finite() {
            out.push_str(" stroke-width=\"");
            num(out, w, decimals_for(m).saturating_add(1));
            out.push('"');
        } else {
            // A zero-width line is the thinnest the viewer can draw.
            out.push_str(" stroke-width=\"1\" vector-effect=\"non-scaling-stroke\"");
        }
        match style.cap {
            Cap::Butt => {}
            Cap::Round => out.push_str(" stroke-linecap=\"round\""),
            Cap::Square => out.push_str(" stroke-linecap=\"square\""),
        }
        match style.join {
            Join::Miter => {
                if style.miter_limit != 4.0 {
                    out.push_str(" stroke-miterlimit=\"");
                    num(out, style.miter_limit.max(1.0), 3);
                    out.push('"');
                }
            }
            Join::Round => out.push_str(" stroke-linejoin=\"round\""),
            Join::Bevel => out.push_str(" stroke-linejoin=\"bevel\""),
        }
        if style.dash.iter().any(|v| *v > 0.0) && style.dash.iter().all(|v| *v >= 0.0) {
            out.push_str(" stroke-dasharray=\"");
            for (i, v) in style.dash.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                num(out, *v, 4);
            }
            out.push('"');
            if style.phase != 0.0 {
                out.push_str(" stroke-dashoffset=\"");
                num(out, style.phase, 4);
                out.push('"');
            }
        }
        out.push_str("/>");
        self.check()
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
        let id = match self.glyphs.get(&key) {
            Some((id, _)) => *id,
            None => {
                let id = self.id();
                let _ = write!(self.defs, "<path id=\"g{id}\" d=\"");
                path_data(&mut self.defs, outline, glyph_decimals(outline));
                self.defs.push_str("\"/>");
                self.glyphs.insert(key, (id, Rc::clone(outline)));
                written = outline.segs.len();
                id
            }
        };
        let out = self.enter(st);
        let _ = write!(out, "<use xlink:href=\"#g{id}\" transform=\"matrix(");
        matrix(out, m, ' ');
        out.push_str(")\" fill=\"");
        colour(out, paint);
        out.push('"');
        opacity(out, "fill-opacity", paint.alpha);
        out.push_str("/>");
        self.check()?;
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
        let rgb = match (img.stencil, stencil) {
            (true, Some(p)) => p.colour.to_srgb().map(|v| (v * 255.0 + 0.5) as u8),
            (true, None) => return Ok(()),
            _ => [0; 3],
        };
        let (k, w, h, s) = raster_key(img);
        let key = (k, w, h, s, rgb);
        let id = match self.images.get(&key) {
            Some(id) => *id,
            None => {
                let (Ok(wu), Ok(hu)) = (u32::try_from(img.w), u32::try_from(img.h)) else {
                    return Ok(());
                };
                let file = if img.stencil {
                    // The paint's colour, with the coverage as alpha.
                    let gray = rgb[0] == rgb[1] && rgb[1] == rgb[2];
                    let mut px = Vec::with_capacity(img.data.len().saturating_mul(4));
                    for c in &img.data {
                        if gray {
                            px.extend_from_slice(&[rgb[0], *c]);
                        } else {
                            px.extend_from_slice(&[rgb[0], rgb[1], rgb[2], *c]);
                        }
                    }
                    png(&px, wu, hu, if gray { 4 } else { 6 })
                } else {
                    let s = samples(img);
                    match s.alpha {
                        None => png(&s.colour, wu, hu, if s.channels == 1 { 0 } else { 2 }),
                        Some(a) => {
                            let n = usize::from(s.channels);
                            let mut px = Vec::with_capacity(a.len().saturating_mul(n + 1));
                            for (c, al) in s.colour.chunks(n.max(1)).zip(&a) {
                                px.extend_from_slice(c);
                                px.push(*al);
                            }
                            png(&px, wu, hu, if n == 1 { 4 } else { 6 })
                        }
                    }
                };
                let id = self.id();
                let d = &mut self.defs;
                let _ = write!(
                    d,
                    "<image id=\"i{id}\" width=\"{wu}\" height=\"{hu}\" preserveAspectRatio=\"none\""
                );
                // A small image drawn large isn't smoothed unless it asks to
                // be, as PDF viewers draw it.
                let scale = m[0].hypot(m[1]).min(m[2].hypot(m[3]));
                if !img.smooth && scale >= 2.0 {
                    d.push_str(" style=\"image-rendering:pixelated\"");
                }
                d.push_str(" xlink:href=\"data:image/png;base64,");
                base64(d, &file);
                d.push_str("\"/>");
                self.images.insert(key, id);
                self.check()?;
                id
            }
        };
        let out = self.enter(st);
        let _ = write!(out, "<use xlink:href=\"#i{id}\" transform=\"matrix(");
        matrix(out, m, ' ');
        out.push_str(")\"");
        opacity(out, "opacity", alpha);
        out.push_str("/>");
        self.check()
    }

    fn begin_group(&mut self, _st: &State, isolated: bool) {
        self.levels.push(Level {
            isolated,
            ..Level::default()
        });
    }

    fn end_group(
        &mut self,
        st: &State,
        blend: Blend,
        alpha: f64,
        mask: Option<&Rc<Mask>>,
    ) -> Result<()> {
        if self.levels.len() < 2 {
            return Ok(());
        }
        let Some(mut lv) = self.levels.pop() else {
            return Ok(());
        };
        Svg::close_wrap(&mut lv);
        let mask = mask.map(|m| self.mask_id(st, m));
        let parent = self.level();
        // Its content is clipped already.
        Svg::close_wrap(parent);
        let out = &mut parent.body;
        out.push_str("<g");
        opacity(out, "opacity", alpha);
        if let Some(m) = mask {
            let _ = write!(out, " mask=\"url(#m{m})\"");
        }
        if blend != Blend::Normal || lv.isolated {
            out.push_str(" style=\"");
            if blend != Blend::Normal {
                let _ = write!(out, "mix-blend-mode:{};", css_blend(blend));
            }
            if lv.isolated {
                out.push_str("isolation:isolate");
            }
            out.push('"');
        }
        out.push('>');
        out.push_str(&lv.body);
        out.push_str("</g>");
        self.check()
    }
}

impl Document {
    /// Page `index` (0-based) as an SVG document, as shown: the CropBox,
    /// after `/Rotate`, scaled by `/UserUnit`, in points (D152). Paths and
    /// glyph outlines are vectors and images are embedded PNGs; shadings,
    /// tiling patterns drawn as tiles, and soft masks are rasters at
    /// [`VectorOptions::raster_dpi`]. Text is drawn as glyph shapes; with
    /// [`VectorOptions::selectable_text`] it is also there as invisible
    /// `<text>`, to select, copy, search and read aloud. That text leaves
    /// out hidden layers, and includes the text of the annotations drawn.
    pub fn render_page_svg(&self, index: usize, opts: &VectorOptions) -> Result<String> {
        let _op = self.operation();
        let (page, to_disp, (w, h)) = super::vector_page(self, index, opts)?;
        let mut dev = VectorDevice::new(
            Svg::new(opts.max_bytes),
            to_disp,
            (w, h),
            false,
            opts.raster_dpi,
            opts.max_bytes,
            1,
        );
        let mut fonts = super::interp::FontCache::default();
        super::interp::run_page(
            self,
            &page,
            &mut dev,
            &opts.fonts,
            &mut fonts,
            opts.annotations,
            &opts.codecs,
            &opts.layers,
            true,
        )?;
        if let Some(e) = dev.err.take() {
            return Err(e);
        }
        if opts.selectable_text {
            let text = self.drawn_text(index, opts.annotations, &opts.layers, opts.max_bytes)?;
            dev.b.text_layer(&text)?;
        }
        Ok(dev.b.finish(w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        for (i, o) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            let mut s = String::new();
            base64(&mut s, i.as_bytes());
            assert_eq!(s, o);
        }
    }

    #[test]
    fn blend_names() {
        assert_eq!(css_blend(Blend::ColorDodge), "color-dodge");
        assert_eq!(css_blend(Blend::Multiply), "multiply");
    }
}
