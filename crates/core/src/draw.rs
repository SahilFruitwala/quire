//! Drawing into page content (#139): paths, colours, line style,
//! clipping, transparency, images and text, appended to a page, put
//! behind its content, or replacing it.
//!
//! A [`Drawing`] records commands; [`Document::draw`] writes them as
//! content operators. Coordinates are displayed-page points, as for
//! [`Document::place_image`] and [`Document::draw_text`] (D53): origin at
//! the top left of the page as shown, y down, after `/Rotate` and the
//! CropBox. A `cm` at the start maps them to the page's user space, so
//! the drawing is upright however the page is rotated. Images and text
//! are flipped back so they are upright too.

use crate::content::{Matrix, Op, Rect, concat};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, Object};
use crate::redact::DisplayFrame;
use crate::stamp::{ImageFit, orientation};
use crate::textdraw::{DrawFont, key_for};

/// A colour, components 0–1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Color {
    Gray(f64),
    Rgb(f64, f64, f64),
    Cmyk(f64, f64, f64, f64),
}

/// Which areas a fill or clip covers where a path crosses itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

/// Where [`Document::draw`] puts a drawing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DrawMode {
    /// After the page's content, on top of it.
    #[default]
    Append,
    /// Before the page's content, under it (a background or watermark
    /// that content with an opaque background will hide).
    Behind,
    /// Instead of the page's content. Resources the page has are kept.
    Replace,
}

/// The 16 blend modes (ISO 32000 §11.3.5).
const BLEND_MODES: [&str; 16] = [
    "Normal",
    "Multiply",
    "Screen",
    "Overlay",
    "Darken",
    "Lighten",
    "ColorDodge",
    "ColorBurn",
    "HardLight",
    "SoftLight",
    "Difference",
    "Exclusion",
    "Hue",
    "Saturation",
    "Color",
    "Luminosity",
];

#[derive(Debug, Clone, PartialEq)]
enum Cmd {
    Move(f64, f64),
    Line(f64, f64),
    Curve([f64; 6]),
    Close,
    Rect(f64, f64, f64, f64),
    Fill(FillRule),
    Stroke,
    FillStroke(FillRule),
    Clip(FillRule),
    Save,
    Restore,
    Transform(Matrix),
    FillColor(Color),
    StrokeColor(Color),
    LineWidth(f64),
    LineCap(u8),
    LineJoin(u8),
    MiterLimit(f64),
    Dash(Vec<f64>, f64),
    Opacity(f64, f64),
    Blend(String),
    Image(Vec<u8>, Rect, ImageFit),
    Text {
        x: f64,
        y: f64,
        text: String,
        font: DrawFont,
        size: f64,
        /// Hidden text stretched to this width ([`Drawing::hidden_text`]).
        width: Option<f64>,
    },
}

/// Commands to draw on a page with [`Document::draw`].
///
/// Paths are built with `move_to`, `line_to`, `curve_to`, `close` and
/// `rect`, then painted with `fill`, `stroke` or `fill_stroke`, or made a
/// clip with `clip`. State (colours, line style, opacity, blend mode,
/// transform, clip) lasts until a `restore` undoes the `save` before it,
/// as in PDF; it can't change while a path is being built. Text and
/// images use the current transform and clip, and text the fill colour.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawing {
    cmds: Vec<Cmd>,
}

impl Drawing {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether nothing has been recorded.
    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    fn push(&mut self, c: Cmd) -> &mut Self {
        self.cmds.push(c);
        self
    }

    /// Start a new subpath at (`x`, `y`).
    pub fn move_to(&mut self, x: f64, y: f64) -> &mut Self {
        self.push(Cmd::Move(x, y))
    }
    /// A straight line to (`x`, `y`).
    pub fn line_to(&mut self, x: f64, y: f64) -> &mut Self {
        self.push(Cmd::Line(x, y))
    }
    /// A cubic Bézier curve through control points (`x1`, `y1`) and
    /// (`x2`, `y2`) to (`x`, `y`).
    pub fn curve_to(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, x: f64, y: f64) -> &mut Self {
        self.push(Cmd::Curve([x1, y1, x2, y2, x, y]))
    }
    /// Close the subpath with a line back to its start.
    pub fn close(&mut self) -> &mut Self {
        self.push(Cmd::Close)
    }
    /// A rectangle as a closed subpath, from its top-left corner.
    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) -> &mut Self {
        self.push(Cmd::Rect(x, y, w, h))
    }
    /// Fill the path with the fill colour.
    pub fn fill(&mut self, rule: FillRule) -> &mut Self {
        self.push(Cmd::Fill(rule))
    }
    /// Stroke the path with the stroke colour and line style.
    pub fn stroke(&mut self) -> &mut Self {
        self.push(Cmd::Stroke)
    }
    /// Fill, then stroke, the path.
    pub fn fill_stroke(&mut self, rule: FillRule) -> &mut Self {
        self.push(Cmd::FillStroke(rule))
    }
    /// Intersect the clip with the path; nothing is painted.
    pub fn clip(&mut self, rule: FillRule) -> &mut Self {
        self.push(Cmd::Clip(rule))
    }
    /// Save the state, for a later `restore`.
    pub fn save(&mut self) -> &mut Self {
        self.push(Cmd::Save)
    }
    /// Restore the state the matching `save` saved.
    pub fn restore(&mut self) -> &mut Self {
        self.push(Cmd::Restore)
    }
    /// Transform later drawing by `m` (`[a, b, c, d, e, f]`, as `cm`).
    pub fn transform(&mut self, m: Matrix) -> &mut Self {
        self.push(Cmd::Transform(m))
    }
    pub fn fill_color(&mut self, c: Color) -> &mut Self {
        self.push(Cmd::FillColor(c))
    }
    pub fn stroke_color(&mut self, c: Color) -> &mut Self {
        self.push(Cmd::StrokeColor(c))
    }
    /// Line width in points; 0 is the thinnest line the device can draw.
    pub fn line_width(&mut self, w: f64) -> &mut Self {
        self.push(Cmd::LineWidth(w))
    }
    /// 0 butt, 1 round, 2 projecting square.
    pub fn line_cap(&mut self, cap: u8) -> &mut Self {
        self.push(Cmd::LineCap(cap))
    }
    /// 0 miter, 1 round, 2 bevel.
    pub fn line_join(&mut self, join: u8) -> &mut Self {
        self.push(Cmd::LineJoin(join))
    }
    pub fn miter_limit(&mut self, m: f64) -> &mut Self {
        self.push(Cmd::MiterLimit(m))
    }
    /// Dash lengths (empty for solid) and the phase to start at.
    pub fn dash(&mut self, lengths: &[f64], phase: f64) -> &mut Self {
        self.push(Cmd::Dash(lengths.to_vec(), phase))
    }
    /// Fill and stroke opacity, 0–1.
    pub fn opacity(&mut self, fill: f64, stroke: f64) -> &mut Self {
        self.push(Cmd::Opacity(fill, stroke))
    }
    /// A blend mode by its PDF name (`Multiply`, `Screen`, …).
    pub fn blend_mode(&mut self, mode: &str) -> &mut Self {
        self.push(Cmd::Blend(mode.to_owned()))
    }
    /// A JPEG or PNG image in `rect` (`x0 y0 x1 y1`), upright.
    pub fn image(&mut self, image: &[u8], rect: Rect, fit: ImageFit) -> &mut Self {
        self.push(Cmd::Image(image.to_vec(), rect, fit))
    }
    /// One line of `text` with its baseline starting at (`x`, `y`), in the
    /// fill colour. Line breaks become spaces; no wrapping (see
    /// [`Document::draw_text`] for boxes).
    pub fn text(&mut self, x: f64, y: f64, text: &str, font: DrawFont, size: f64) -> &mut Self {
        self.push(Cmd::Text {
            x,
            y,
            text: text.to_owned(),
            font,
            size,
            width: None,
        })
    }
    /// One line of invisible text (text rendering mode 3, ISO 32000-2
    /// §9.3.6), baseline starting at (`x`, `y`) and stretched horizontally
    /// to advance `width` points: a text layer over a scan, which can be
    /// selected and searched. Text with no width of its own draws nothing.
    ///
    /// In an embedded font, characters without a glyph are kept too, so any
    /// font does for any script. The characters are placed in the order
    /// given, left to right: give right-to-left words as they are shown, last
    /// letter first, and readers put them back.
    pub fn hidden_text(
        &mut self,
        x: f64,
        y: f64,
        text: &str,
        font: DrawFont,
        size: f64,
        width: f64,
    ) -> &mut Self {
        self.push(Cmd::Text {
            x,
            y,
            text: text.to_owned(),
            font,
            size,
            width: Some(width),
        })
    }
}

/// What [`Document::draw`] drew.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawResult {
    /// Characters drawn that their font has no glyph for.
    pub missing: usize,
}

fn bad(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.to_owned())
}

fn real(v: f64) -> Object {
    Object::Real(v)
}

pub(crate) fn nums(v: &[f64]) -> Vec<Object> {
    v.iter().map(|x| real(*x)).collect()
}

fn op(o: &[u8], args: Vec<Object>) -> Op {
    Op::new(o, args)
}

fn finite(v: &[f64]) -> Result<()> {
    if v.iter().all(|x| x.is_finite() && x.abs() <= 1e9) {
        Ok(())
    } else {
        Err(bad("drawing numbers must be finite and at most 1e9"))
    }
}

fn unit(v: f64, what: &str) -> Result<f64> {
    if (0.0..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err(bad(&format!("{what} must be between 0 and 1")))
    }
}

fn color_op(c: &Color, stroke: bool) -> Result<Op> {
    let (o, v): (&[u8], Vec<f64>) = match *c {
        Color::Gray(g) => (if stroke { b"G" } else { b"g" }, vec![g]),
        Color::Rgb(r, g, b) => (if stroke { b"RG" } else { b"rg" }, vec![r, g, b]),
        Color::Cmyk(c, m, y, k) => (if stroke { b"K" } else { b"k" }, vec![c, m, y, k]),
    };
    for x in &v {
        unit(*x, "colour components")?;
    }
    Ok(op(o, nums(&v)))
}

impl Document {
    /// Draw `drawing` on page `index` (0-based), where `mode` says. The
    /// page keeps its resources; new ones (fonts, images, graphics states)
    /// are added beside them.
    pub fn draw(&mut self, index: usize, drawing: &Drawing, mode: DrawMode) -> Result<DrawResult> {
        let tree = self.page_tree()?;
        let page = tree
            .pages
            .get(index)
            .ok_or_else(|| bad("page index out of range"))?;
        let balanced = std::mem::take(&mut self.balanced);
        let mut res = page
            .dict
            .get(b"Resources")
            .and_then(|o| self.resolve(o).ok())
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_default();

        // Displayed page (y down) → user space.
        let frame = DisplayFrame::of(self, page);
        let pt = |u: f64, v: f64| {
            let p = frame.to_user(&Rect::new(u, v, u, v));
            (p.x0, p.y0)
        };
        let (o, x, y) = (pt(0.0, 0.0), pt(1.0, 0.0), pt(0.0, 1.0));
        let base = [x.0 - o.0, x.1 - o.1, y.0 - o.0, y.1 - o.1, o.0, o.1];

        let resource = |doc: &Document, res: &mut Dict, cat: &str, prefix: &str, obj| {
            let mut d = res
                .get(cat.as_bytes())
                .and_then(|o| doc.resolve(o).ok())
                .and_then(Object::as_dict)
                .cloned()
                .unwrap_or_default();
            let k = key_for(&mut d, prefix, obj);
            res.insert(Name::from(cat), Object::Dict(d));
            k
        };
        let mut ops = Vec::new();
        let mut out = DrawResult::default();
        let mut fonts = Vec::new();
        let mut depth = 0usize;
        // Two passes: the first checks every command without changing the
        // document, so a bad one late in the drawing leaves no trace.
        for dry in [true, false] {
            ops = vec![op(b"q", vec![]), op(b"cm", nums(&base))];
            depth = 0;
            let mut in_path = false;
            let mut has_point = false;

            for c in &drawing.cmds {
                let path_op = matches!(
                    c,
                    Cmd::Move(..) | Cmd::Line(..) | Cmd::Curve(_) | Cmd::Close | Cmd::Rect(..)
                );
                let paint = matches!(
                    c,
                    Cmd::Fill(_) | Cmd::Stroke | Cmd::FillStroke(_) | Cmd::Clip(_)
                );
                if in_path && !path_op && !paint {
                    return Err(bad(
                        "finish the path with fill, stroke or clip before changing state or drawing text or images",
                    ));
                }
                if paint && !in_path {
                    return Err(bad("fill, stroke and clip need a path first"));
                }
                if matches!(c, Cmd::Line(..) | Cmd::Curve(_) | Cmd::Close) && !has_point {
                    return Err(bad("a path starts with moveTo or rect"));
                }
                match c {
                    Cmd::Move(x, y) => {
                        finite(&[*x, *y])?;
                        ops.push(op(b"m", nums(&[*x, *y])));
                        has_point = true;
                    }
                    Cmd::Line(x, y) => {
                        finite(&[*x, *y])?;
                        ops.push(op(b"l", nums(&[*x, *y])));
                    }
                    Cmd::Curve(p) => {
                        finite(p)?;
                        ops.push(op(b"c", nums(p)));
                    }
                    Cmd::Close => ops.push(op(b"h", vec![])),
                    Cmd::Rect(x, y, w, h) => {
                        finite(&[*x, *y, *w, *h])?;
                        ops.push(op(b"re", nums(&[*x, *y, *w, *h])));
                        has_point = true;
                    }
                    Cmd::Fill(r) => ops.push(op(
                        if *r == FillRule::EvenOdd { b"f*" } else { b"f" },
                        vec![],
                    )),
                    Cmd::Stroke => ops.push(op(b"S", vec![])),
                    Cmd::FillStroke(r) => ops.push(op(
                        if *r == FillRule::EvenOdd { b"B*" } else { b"B" },
                        vec![],
                    )),
                    Cmd::Clip(r) => {
                        ops.push(op(
                            if *r == FillRule::EvenOdd { b"W*" } else { b"W" },
                            vec![],
                        ));
                        ops.push(op(b"n", vec![]));
                    }
                    Cmd::Save => {
                        depth = depth.saturating_add(1);
                        if depth > 28 {
                            return Err(bad("save is nested too deeply (at most 28)"));
                        }
                        ops.push(op(b"q", vec![]));
                    }
                    Cmd::Restore => {
                        depth = depth
                            .checked_sub(1)
                            .ok_or_else(|| bad("restore without a matching save"))?;
                        ops.push(op(b"Q", vec![]));
                    }
                    Cmd::Transform(m) => {
                        finite(m)?;
                        ops.push(op(b"cm", nums(m)));
                    }
                    Cmd::FillColor(c) => ops.push(color_op(c, false)?),
                    Cmd::StrokeColor(c) => ops.push(color_op(c, true)?),
                    Cmd::LineWidth(w) => {
                        finite(&[*w])?;
                        if *w < 0.0 {
                            return Err(bad("line width must not be negative"));
                        }
                        ops.push(op(b"w", nums(&[*w])));
                    }
                    Cmd::LineCap(v) | Cmd::LineJoin(v) => {
                        if *v > 2 {
                            return Err(bad("line cap and join are 0, 1 or 2"));
                        }
                        let o: &[u8] = if matches!(c, Cmd::LineCap(_)) {
                            b"J"
                        } else {
                            b"j"
                        };
                        ops.push(op(o, vec![Object::Integer(i64::from(*v))]));
                    }
                    Cmd::MiterLimit(m) => {
                        finite(&[*m])?;
                        if *m < 1.0 {
                            return Err(bad("miter limit must be at least 1"));
                        }
                        ops.push(op(b"M", nums(&[*m])));
                    }
                    Cmd::Dash(a, p) => {
                        finite(a)?;
                        finite(&[*p])?;
                        if a.iter().any(|v| *v < 0.0)
                            || (!a.is_empty() && a.iter().all(|v| *v == 0.0))
                        {
                            return Err(bad("dash lengths must not be negative, and not all zero"));
                        }
                        ops.push(op(b"d", vec![Object::Array(nums(a)), real(*p)]));
                    }
                    Cmd::Opacity(f, s) => {
                        let g = Dict::of(vec![
                            ("Type", Object::Name(Name::from("ExtGState"))),
                            ("ca", real(unit(*f, "opacity")?)),
                            ("CA", real(unit(*s, "opacity")?)),
                        ]);
                        if !dry {
                            let k = resource(self, &mut res, "ExtGState", "QGs", Object::Dict(g));
                            ops.push(op(b"gs", vec![Object::Name(k)]));
                        }
                    }
                    Cmd::Blend(m) => {
                        if !BLEND_MODES.contains(&m.as_str()) {
                            return Err(bad("unknown blend mode"));
                        }
                        let g = Dict::of(vec![
                            ("Type", Object::Name(Name::from("ExtGState"))),
                            ("BM", Object::Name(Name::from(m.as_str()))),
                        ]);
                        if !dry {
                            let k = resource(self, &mut res, "ExtGState", "QGs", Object::Dict(g));
                            ops.push(op(b"gs", vec![Object::Name(k)]));
                        }
                    }
                    Cmd::Image(data, r, fit) => {
                        finite(&[r.x0, r.y0, r.x1, r.y1])?;
                        if r.x1 - r.x0 <= 0.0 || r.y1 - r.y0 <= 0.0 {
                            return Err(bad("image rect must have a positive width and height"));
                        }
                        if dry {
                            continue;
                        }
                        let (im, b, orient) = self.fitted_image(data, *r, *fit)?;
                        // Unit square → box, upright in y-down space: (0, 0)
                        // at the box's bottom left as shown.
                        let place = [b.x1 - b.x0, 0.0, 0.0, b.y0 - b.y1, b.x0, b.y1];
                        let k = resource(self, &mut res, "XObject", "QIm", Object::Ref(im));
                        ops.push(op(b"q", vec![]));
                        ops.push(op(b"cm", nums(&concat(&orientation(orient), &place))));
                        ops.push(op(b"Do", vec![Object::Name(k)]));
                        ops.push(op(b"Q", vec![]));
                    }
                    Cmd::Text {
                        x,
                        y,
                        text,
                        font,
                        size,
                        width,
                    } => {
                        finite(&[*x, *y])?;
                        if !(size.is_finite() && *size > 0.0 && *size <= 10_000.0) {
                            return Err(bad("size must be above 0 and at most 10000"));
                        }
                        if width.is_some_and(|w| !(w > 0.0 && w <= 1e9)) {
                            return Err(bad("hidden text width must be above 0 and at most 1e9"));
                        }
                        // The first pass only checks the font.
                        let text = if dry { "" } else { text };
                        let s = self.shape(font, text, f64::INFINITY, *size, width.is_some())?;
                        let Some(line) = s.lines.first().filter(|l| !l.is_empty()) else {
                            continue;
                        };
                        // Horizontal scale, so that the advance is `width`.
                        let sx = width.map_or(1.0, |w| w * 1000.0 / (line.width * size));
                        // No advance of its own, or one too small to stretch.
                        if !(sx > 0.0 && sx <= 1e9) {
                            continue;
                        }
                        out.missing = out.missing.saturating_add(line.missing);
                        if let Some(id) = s.embedded
                            && !fonts.contains(&id)
                        {
                            fonts.push(id);
                        }
                        let k = resource(self, &mut res, "Font", "QF", s.font);
                        ops.push(op(b"BT", vec![]));
                        ops.push(op(b"Tf", vec![Object::Name(k), real(*size)]));
                        // Rendering mode 3 outlives the text object: put
                        // back 0 for what follows.
                        let mode = |m| op(b"Tr", vec![Object::Integer(m)]);
                        if width.is_some() {
                            ops.push(mode(3));
                        }
                        ops.push(op(b"Tm", nums(&[sx, 0.0, 0.0, -1.0, *x, *y])));
                        self.show(s.embedded, line, width.is_some(), &mut ops)?;
                        if width.is_some() {
                            ops.push(mode(0));
                        }
                        ops.push(op(b"ET", vec![]));
                    }
                }
                if paint {
                    in_path = false;
                    has_point = false;
                } else if path_op {
                    in_path = true;
                }
            }
            if in_path {
                return Err(bad(
                    "the drawing ends inside a path: fill, stroke or clip it",
                ));
            }
        }
        for _ in 0..=depth {
            ops.push(op(b"Q", vec![]));
        }
        for id in fonts {
            self.write_font(id)?;
        }

        match mode {
            DrawMode::Append => self.append_page_ops(page, ops, res, balanced)?,
            DrawMode::Behind => {
                let old = self.page_ops(page)?;
                ops.extend(old);
                self.set_page_ops(page.id, &ops)?;
                crate::redact::set_resources(self, page.id, res)?;
            }
            DrawMode::Replace => {
                self.set_page_ops(page.id, &ops)?;
                crate::redact::set_resources(self, page.id, res)?;
            }
        }
        Ok(out)
    }
}
