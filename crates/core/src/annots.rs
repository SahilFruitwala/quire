//! Adding markup annotations (D32): sticky notes, text markup, ink,
//! shapes and free text, each with a generated appearance stream.
//!
//! Geometry is in the page's default user space (points, origin at the
//! lower-left of the media box, before `/Rotate`). Appearances are drawn
//! in page coordinates: `/BBox` equals `/Rect` and there is no `/Matrix`.

use crate::annot_ext as ext;
use crate::attachments::AttachOptions;
use crate::content::{Rect, concat};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{fmt, glyph_width, lit, text_string, win_ansi};
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};
use crate::stamp::{ImageFit, orientation};

/// Most points in one annotation (ink strokes, polygons, quads × 4).
const MAX_POINTS: usize = 100_000;
/// Bézier circle constant.
const KAPPA: f64 = 0.552_284_75;

/// A point in default user space.
pub type Point = (f64, f64);

/// The geometry and type of an annotation.
#[derive(Debug, Clone, PartialEq)]
pub enum AnnotKind {
    /// Sticky note with its icon's lower-left corner at the point.
    Note(Point),
    /// Text markup over quadrilaterals, each in `/QuadPoints` order:
    /// upper-left, upper-right, lower-left, lower-right.
    Highlight(Vec<[Point; 4]>),
    Underline(Vec<[Point; 4]>),
    StrikeOut(Vec<[Point; 4]>),
    /// A zigzag underline along the bottom edge of each quad (D301).
    Squiggly(Vec<[Point; 4]>),
    /// Freehand strokes.
    Ink(Vec<Vec<Point>>),
    /// Rectangle `[x0 y0 x1 y1]`.
    Square([f64; 4]),
    /// Ellipse inscribed in `[x0 y0 x1 y1]`.
    Circle([f64; 4]),
    Line(Point, Point),
    Polygon(Vec<Point>),
    PolyLine(Vec<Point>),
    /// Text in a box `[x0 y0 x1 y1]`, Helvetica at `size` points, wrapped.
    FreeText {
        rect: [f64; 4],
        text: String,
        size: f64,
    },
    /// A standard stamp (`/Name`: "Approved", "Draft", …, see
    /// [`STAMP_NAMES`]) in `[x0 y0 x1 y1]`, drawn as a bordered box with
    /// its words.
    Stamp {
        rect: [f64; 4],
        name: String,
    },
    /// An image stamp (JPEG or PNG) in `[x0 y0 x1 y1]`, default user
    /// space.
    ImageStamp {
        rect: [f64; 4],
        image: Vec<u8>,
        fit: ImageFit,
    },
    /// A caret (an insertion mark) in `[x0 y0 x1 y1]`; `paragraph` adds
    /// the paragraph symbol (`/Sy /P`).
    Caret {
        rect: [f64; 4],
        paragraph: bool,
    },
    /// The pop-up window of annotation `parent` (on the same page), at
    /// `rect`, open or not. The parent gets the `/Popup` key.
    Popup {
        parent: ObjId,
        rect: [f64; 4],
        open: bool,
    },
    /// A reply to annotation `to` (on the same page): a text annotation
    /// with `/IRT` and `/RT` (`/R`, or `/Group` when `group`). Its words
    /// are the annotation's `contents`.
    Reply {
        to: ObjId,
        group: bool,
    },
    /// A file attachment with its icon's lower-left corner at `at`. The
    /// file is embedded under `file_name`; `icon` is "PushPin",
    /// "GraphPushPin", "Paperclip" or "Tag".
    FileAttachment {
        at: Point,
        file_name: String,
        data: Vec<u8>,
        icon: String,
        mime: Option<String>,
    },
}

/// The standard stamp names (`/Name`).
pub const STAMP_NAMES: [&str; 14] = [
    "Approved",
    "Experimental",
    "NotApproved",
    "AsIs",
    "Expired",
    "NotForPublicRelease",
    "Confidential",
    "Final",
    "Sold",
    "Departmental",
    "ForComment",
    "TopSecret",
    "Draft",
    "ForPublicRelease",
];

/// A line ending style (`/LE`, ISO 32000 §12.5.6.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineEnd {
    #[default]
    None,
    Square,
    Circle,
    Diamond,
    OpenArrow,
    ClosedArrow,
    Butt,
    ROpenArrow,
    RClosedArrow,
    Slash,
}

impl LineEnd {
    const NAMES: [&'static str; 10] = [
        "None",
        "Square",
        "Circle",
        "Diamond",
        "OpenArrow",
        "ClosedArrow",
        "Butt",
        "ROpenArrow",
        "RClosedArrow",
        "Slash",
    ];
    const ALL: [LineEnd; 10] = [
        LineEnd::None,
        LineEnd::Square,
        LineEnd::Circle,
        LineEnd::Diamond,
        LineEnd::OpenArrow,
        LineEnd::ClosedArrow,
        LineEnd::Butt,
        LineEnd::ROpenArrow,
        LineEnd::RClosedArrow,
        LineEnd::Slash,
    ];

    /// The PDF name, "OpenArrow" and so on.
    pub fn name(self) -> &'static str {
        Self::NAMES.get(self as usize).copied().unwrap_or("None")
    }

    /// The style named `name`.
    pub fn from_name(name: &[u8]) -> Option<LineEnd> {
        Self::NAMES
            .iter()
            .position(|n| n.as_bytes() == name)
            .and_then(|i| Self::ALL.get(i).copied())
    }

    /// The style at `i` in the order of the PDF names (None, Square,
    /// Circle, Diamond, OpenArrow, ClosedArrow, Butt, ROpenArrow,
    /// RClosedArrow, Slash).
    pub fn from_index(i: usize) -> Option<LineEnd> {
        Self::ALL.get(i).copied()
    }
}

/// An annotation for [`Document::add_annotation`].
#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    pub kind: AnnotKind,
    /// Stroke (or text) colour, RGB 0–1.
    pub color: [f64; 3],
    /// Interior colour for squares, circles and polygons.
    pub fill: Option<[f64; 3]>,
    /// Constant opacity 0–1 (`/CA`).
    pub opacity: f64,
    /// Border width in points (shapes, lines, ink).
    pub width: f64,
    /// Author (`/T`).
    pub author: Option<String>,
    /// Comment text (`/Contents`).
    pub contents: Option<String>,
    /// Modification date as a PDF date string (`D:YYYYMMDDHHmmSSZ`).
    pub modified: Option<String>,
    /// Line endings at the start and end of a line or polyline (`/LE`); a
    /// free text callout's `/LE` is the first. Closed shapes are filled
    /// with `fill` (`/IC`).
    pub line_ends: [LineEnd; 2],
    /// A free text's callout line (`/CL`): 2 points (from, to the text
    /// box) or 3 (from, knee, to). Empty for plain free text.
    pub callout: Vec<Point>,
    /// Cloudy border (`/BE /S /C`) on squares, circles and polygons: the
    /// intensity 1 or 2, or 0 for none.
    pub cloud: u8,
    /// Border dash lengths, on and off in turn (`/BS /D`); empty for solid.
    pub dash: Vec<f64>,
}

impl Annotation {
    pub fn new(kind: AnnotKind) -> Self {
        // Standard stamps are red, green or blue; the rest yellow.
        let color = match &kind {
            AnnotKind::Stamp { name, .. } => ext::STAMPS
                .iter()
                .find(|s| s.0 == name)
                .map_or([1.0, 0.82, 0.0], |s| s.2),
            _ => [1.0, 0.82, 0.0],
        };
        Annotation {
            kind,
            color,
            fill: None,
            opacity: 1.0,
            width: 1.0,
            author: None,
            contents: None,
            modified: None,
            line_ends: [LineEnd::None; 2],
            callout: Vec::new(),
            cloud: 0,
            dash: Vec::new(),
        }
    }
}

fn invalid(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.to_owned())
}

#[inline(never)]
fn nums(v: &[f64]) -> Object {
    Object::Array(v.iter().map(|x| Object::Real(*x)).collect())
}

#[inline(never)]
fn name(s: &str) -> Object {
    Object::Name(Name::from(s))
}

/// Set `k` in `d`. Kept out of line: inlined at every key, it takes
/// kilobytes of the WASM budget (D301).
#[inline(never)]
fn put(d: &mut Dict, k: &str, v: Object) {
    d.insert(Name::from(k), v);
}

#[inline(never)]
fn rgb(c: [f64; 3]) -> String {
    format!("{} {} {}", fmt(c[0]), fmt(c[1]), fmt(c[2]))
}

#[inline(never)]
fn norm(r: [f64; 4]) -> [f64; 4] {
    [
        r[0].min(r[2]),
        r[1].min(r[3]),
        r[0].max(r[2]),
        r[1].max(r[3]),
    ]
}

#[inline(never)]
fn bounds(points: impl Iterator<Item = Point>, pad: f64) -> Option<[f64; 4]> {
    let mut b: Option<[f64; 4]> = None;
    for (x, y) in points {
        b = Some(match b {
            None => [x, y, x, y],
            Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
        });
    }
    b.map(|[x0, y0, x1, y1]| [x0 - pad, y0 - pad, x1 + pad, y1 + pad])
}

#[inline(never)]
fn path(out: &mut String, pts: &[Point], close: bool) {
    for (i, (x, y)) in pts.iter().enumerate() {
        let op = if i == 0 { "m" } else { "l" };
        out.push_str(&format!("{} {} {op}\n", fmt(*x), fmt(*y)));
    }
    if close {
        out.push_str("h\n");
    }
}

#[inline(never)]
pub(crate) fn ellipse(out: &mut String, r: [f64; 4]) {
    let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    let (rx, ry) = ((r[2] - r[0]) / 2.0, (r[3] - r[1]) / 2.0);
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    let f = fmt;
    out.push_str(&format!("{} {} m\n", f(cx + rx), f(cy)));
    out.push_str(&format!(
        "{} {} {} {} {} {} c\n",
        f(cx + rx),
        f(cy + ky),
        f(cx + kx),
        f(cy + ry),
        f(cx),
        f(cy + ry)
    ));
    out.push_str(&format!(
        "{} {} {} {} {} {} c\n",
        f(cx - kx),
        f(cy + ry),
        f(cx - rx),
        f(cy + ky),
        f(cx - rx),
        f(cy)
    ));
    out.push_str(&format!(
        "{} {} {} {} {} {} c\n",
        f(cx - rx),
        f(cy - ky),
        f(cx - kx),
        f(cy - ry),
        f(cx),
        f(cy - ry)
    ));
    out.push_str(&format!(
        "{} {} {} {} {} {} c\nh\n",
        f(cx + kx),
        f(cy - ry),
        f(cx + rx),
        f(cy - ky),
        f(cx + rx),
        f(cy)
    ));
}

/// `/Resources /Font` with `/Helv` as the standard font `base`.
#[inline(never)]
fn font_res(base: &str) -> Object {
    let mut font = Dict::new();
    put(&mut font, "Type", name("Font"));
    put(&mut font, "Subtype", name("Type1"));
    put(&mut font, "BaseFont", name(base));
    put(&mut font, "Encoding", name("WinAnsiEncoding"));
    let mut fonts = Dict::new();
    put(&mut fonts, "Helv", Object::Dict(font));
    Object::Dict(fonts)
}

/// Whether `a` has a border or line that can be dashed (D301).
pub(crate) fn takes_dash(a: &Annotation) -> bool {
    matches!(
        a.kind,
        AnnotKind::Square(_)
            | AnnotKind::Circle(_)
            | AnnotKind::Line(..)
            | AnnotKind::Polygon(_)
            | AnnotKind::PolyLine(_)
            | AnnotKind::Ink(_)
    ) || (matches!(a.kind, AnnotKind::FreeText { .. }) && !a.callout.is_empty())
}

/// Whether `d` can be a dash pattern: no negative length, and not all
/// zero in the 3 decimals numbers are written with.
pub(crate) fn dash_ok(d: &[f64]) -> bool {
    d.iter().all(|v| v.is_finite() && *v >= 0.0) && d.iter().any(|v| *v >= 0.001)
}

/// Refuse a dash on a kind without one, or one that can't be drawn.
fn check_dash(a: &Annotation) -> Result<()> {
    if a.dash.is_empty() {
        return Ok(());
    }
    if !takes_dash(a) {
        return Err(invalid("dash is for shapes, lines, ink and callouts"));
    }
    if !dash_ok(&a.dash) {
        return Err(invalid("dash lengths can't be negative or all zero"));
    }
    Ok(())
}

/// A zigzag along the bottom edge of `q`, inside it, in at most `max`
/// steps. It runs from 3% to 15% of the way up, at about 45 degrees.
fn squiggle(out: &mut String, q: &[Point; 4], hgt: f64, max: usize) {
    let [ul, ur, ll, lr] = *q;
    // Weighted sums can't overflow where differences of the ends can.
    let lerp = |a: Point, b: Point, t: f64| (a.0 * (1.0 - t) + b.0 * t, a.1 * (1.0 - t) + b.1 * t);
    let len = (lr.0 - ll.0).hypot(lr.1 - ll.1);
    let n = ((len / (hgt * 0.12).max(0.001)).ceil() as usize).clamp(1, max);
    let mut pts = Vec::new();
    for i in 0..=n {
        let s = i as f64 / n as f64;
        let t = if i % 2 == 0 { 0.03 } else { 0.15 };
        pts.push(lerp(lerp(ll, lr, s), lerp(ul, ur, s), t));
    }
    path(out, &pts, false);
}

/// The scallop size of a cloudy border of intensity `i` on a shape whose
/// smaller side is `side`.
fn cloud_size(i: u8, side: f64) -> f64 {
    (6.0 + 3.0 * f64::from(i)).min(side / 3.0).max(0.5)
}

fn finite(a: &Annotation) -> bool {
    let mut ok = a
        .color
        .iter()
        .chain(a.fill.iter().flatten())
        .all(|v| v.is_finite())
        && a.opacity.is_finite()
        && a.width.is_finite()
        && a.dash.iter().all(|v| v.is_finite());
    let mut pt = |p: &Point| ok &= p.0.is_finite() && p.1.is_finite();
    match &a.kind {
        AnnotKind::Note(p) => pt(p),
        AnnotKind::Highlight(q)
        | AnnotKind::Underline(q)
        | AnnotKind::StrikeOut(q)
        | AnnotKind::Squiggly(q) => {
            q.iter().flatten().for_each(pt);
        }
        AnnotKind::Ink(s) => s.iter().flatten().for_each(pt),
        AnnotKind::Square(r) | AnnotKind::Circle(r) => {
            r.iter().for_each(|v| ok &= v.is_finite());
        }
        AnnotKind::FreeText { rect, size, .. } => {
            rect.iter().for_each(|v| ok &= v.is_finite());
            ok &= size.is_finite();
        }
        AnnotKind::Line(a, b) => {
            pt(a);
            pt(b);
        }
        AnnotKind::Polygon(p) | AnnotKind::PolyLine(p) => p.iter().for_each(pt),
        AnnotKind::Stamp { rect, .. }
        | AnnotKind::ImageStamp { rect, .. }
        | AnnotKind::Caret { rect, .. }
        | AnnotKind::Popup { rect, .. } => rect.iter().for_each(|v| ok &= v.is_finite()),
        AnnotKind::FileAttachment { at, .. } => pt(at),
        AnnotKind::Reply { .. } => {}
    }
    a.callout
        .iter()
        .for_each(|p| ok &= p.0.is_finite() && p.1.is_finite());
    ok
}

fn count(k: &AnnotKind) -> usize {
    match k {
        AnnotKind::Highlight(q)
        | AnnotKind::Underline(q)
        | AnnotKind::StrikeOut(q)
        | AnnotKind::Squiggly(q) => q.len().saturating_mul(4),
        AnnotKind::Ink(s) => s.iter().map(Vec::len).fold(0, usize::saturating_add),
        AnnotKind::Polygon(p) | AnnotKind::PolyLine(p) => p.len(),
        _ => 2,
    }
}

impl Document {
    /// Add `annot` to page `page` (0-based) and return its object id.
    pub fn add_annotation(&mut self, page: usize, annot: &Annotation) -> Result<ObjId> {
        let tree = self.page_tree()?;
        let pg = tree
            .pages
            .get(page)
            .ok_or_else(|| invalid("page index out of range"))?
            .id;
        if matches!(
            annot.kind,
            AnnotKind::Popup { .. } | AnnotKind::Reply { .. }
        ) {
            return self.add_linked(page, pg, annot);
        }
        let d = self.build_annotation(pg, annot)?;
        let id = self.add(Object::Dict(d))?;
        let (_, mut annots) = self.page_annots(page)?;
        annots.push(Object::Ref(id));
        self.set_annots(pg, annots)?;
        Ok(id)
    }

    /// A pop-up or a reply to an annotation on page `page`, linked to it.
    fn add_linked(&mut self, page: usize, pg: ObjId, annot: &Annotation) -> Result<ObjId> {
        if !finite(annot) {
            return Err(invalid("annotation numbers must be finite"));
        }
        let (to, popup) = match &annot.kind {
            AnnotKind::Popup { parent, .. } => (*parent, true),
            AnnotKind::Reply { to, .. } => (*to, false),
            _ => return Err(invalid("not a pop-up or reply")),
        };
        check_dash(annot)?;
        let (_, pr, mut parent) = self.find_annot(page, to)?;
        let sub = self
            .get_key(&parent, b"Subtype")
            .ok()
            .and_then(Object::as_name);
        if matches!(sub, Some(b"Popup" | b"Link" | b"Widget")) {
            return Err(invalid(
                "pop-ups and replies belong to markup annotations, not links, widgets or pop-ups",
            ));
        }
        let mut d = Dict::new();
        put(&mut d, "Type", name("Annot"));
        put(&mut d, "P", Object::Ref(pg));
        match &annot.kind {
            AnnotKind::Popup { rect, open, .. } => {
                if parent.get(b"Popup").is_some() {
                    return Err(invalid("that annotation already has a pop-up"));
                }
                put(&mut d, "Subtype", name("Popup"));
                put(&mut d, "Rect", nums(&norm(*rect)));
                put(&mut d, "Open", Object::Bool(*open));
                put(&mut d, "Parent", Object::Ref(pr));
            }
            _ => {
                let group = matches!(annot.kind, AnnotKind::Reply { group: true, .. });
                // A reply has no appearance of its own; it sits where the
                // annotation it answers does.
                let rect = match self.get_key(&parent, b"Rect") {
                    Ok(r) => r.clone(),
                    Err(_) => nums(&[0.0; 4]),
                };
                put(&mut d, "Subtype", name("Text"));
                put(&mut d, "F", Object::Integer(4));
                put(&mut d, "Rect", rect);
                put(&mut d, "IRT", Object::Ref(pr));
                put(&mut d, "RT", name(if group { "Group" } else { "R" }));
                put(&mut d, "C", nums(&annot.color.map(|v| v.clamp(0.0, 1.0))));
                self.text_keys(&mut d, annot);
            }
        }
        let id = self.add(Object::Dict(d))?;
        if popup {
            put(&mut parent, "Popup", Object::Ref(id));
            self.set(pr, Object::Dict(parent));
        }
        let (_, mut annots) = self.page_annots(page)?;
        annots.push(Object::Ref(id));
        self.set_annots(pg, annots)?;
        Ok(id)
    }

    /// `/T`, `/Contents` and `/M` from `annot`.
    fn text_keys(&self, d: &mut Dict, annot: &Annotation) {
        for (key, v) in [("T", &annot.author), ("Contents", &annot.contents)] {
            if let Some(v) = v {
                put(d, key, text_string(v));
            }
        }
        if let Some(m) = &annot.modified {
            put(
                d,
                "M",
                Object::String(PdfString {
                    bytes: m.as_bytes().to_vec(),
                    hex: false,
                }),
            );
        }
    }

    /// The dictionary of `annot` on page object `pg`, with its appearance
    /// stream added to the document.
    pub(crate) fn build_annotation(&mut self, pg: ObjId, annot: &Annotation) -> Result<Dict> {
        if !finite(annot) {
            return Err(invalid("annotation numbers must be finite"));
        }
        let points = count(&annot.kind)
            .saturating_add(annot.callout.len())
            .saturating_add(annot.dash.len());
        if points > MAX_POINTS {
            return Err(invalid("too many points in one annotation"));
        }
        if matches!(
            annot.kind,
            AnnotKind::Popup { .. } | AnnotKind::Reply { .. }
        ) {
            return Err(invalid("pop-ups and replies are added, not built"));
        }
        check_dash(annot)?;
        let color = annot.color.map(|v| v.clamp(0.0, 1.0));
        let fill = annot.fill.map(|c| c.map(|v| v.clamp(0.0, 1.0)));
        let opacity = annot.opacity.clamp(0.0, 1.0);
        let w = annot.width.clamp(0.0, 1000.0);
        let half = w / 2.0;
        let cloud = annot.cloud.min(2);
        let ends = annot.line_ends;
        // Room a line ending takes beyond the line.
        let le_pad = if ends.iter().any(|e| *e != LineEnd::None) {
            ext::end_size(w)
        } else {
            0.0
        };

        let mut d = Dict::new();
        put(&mut d, "Type", name("Annot"));
        put(&mut d, "F", Object::Integer(4));
        put(&mut d, "P", Object::Ref(pg));
        put(&mut d, "C", nums(&color));
        let mut body = String::new();
        let mut res = Dict::new();
        let dashed = !annot.dash.is_empty();
        // Round caps lengthen each dash by the width and close the gaps,
        // so a dash has butt caps, unless a length is zero: that is a dot
        // only with round ones.
        let butt = dashed && annot.dash.iter().all(|v| *v >= 0.001);
        let cap = u8::from(!butt);
        let mut stroke = format!("{} RG {} w {cap} J 1 j\n", rgb(color), fmt(w));
        if dashed {
            stroke.push('[');
            for (i, v) in annot.dash.iter().enumerate() {
                if i > 0 {
                    stroke.push(' ');
                }
                stroke.push_str(&fmt(*v));
            }
            stroke.push_str("] 0 d\n");
        }
        // Line endings are drawn solid.
        let solid = |b: &mut String| {
            if dashed {
                b.push_str("[] 0 d\n");
            }
        };
        let fill_op = |b: &mut String| match fill {
            Some(f) => {
                b.push_str(&format!("{} rg\n", rgb(f)));
                "B\n"
            }
            None => "S\n",
        };
        let need = |ok: bool, m: &str| if ok { Ok(()) } else { Err(invalid(m)) };

        let rect = match &annot.kind {
            AnnotKind::Note((x, y)) => {
                put(&mut d, "Subtype", name("Text"));
                put(&mut d, "Name", name("Note"));
                let r = [*x, *y, x + 20.0, y + 20.0];
                body.push_str(&format!(
                    "{} rg 0 G 1 w {} {} 19 19 re B\n0 G 0.8 w\n",
                    rgb(color),
                    fmt(x + 0.5),
                    fmt(y + 0.5)
                ));
                for k in [14.0, 10.0, 6.0] {
                    body.push_str(&format!(
                        "{} {} m {} {} l S\n",
                        fmt(x + 4.0),
                        fmt(y + k),
                        fmt(x + 16.0),
                        fmt(y + k)
                    ));
                }
                r
            }
            AnnotKind::Highlight(q)
            | AnnotKind::Underline(q)
            | AnnotKind::StrikeOut(q)
            | AnnotKind::Squiggly(q) => {
                need(!q.is_empty(), "text markup needs at least one quad")?;
                let sub = match &annot.kind {
                    AnnotKind::Highlight(_) => "Highlight",
                    AnnotKind::Underline(_) => "Underline",
                    AnnotKind::Squiggly(_) => "Squiggly",
                    _ => "StrikeOut",
                };
                put(&mut d, "Subtype", name(sub));
                let flat: Vec<f64> = q.iter().flatten().flat_map(|(x, y)| [*x, *y]).collect();
                put(&mut d, "QuadPoints", nums(&flat));
                if sub == "Highlight" {
                    let mut gs = Dict::new();
                    put(&mut gs, "BM", name("Multiply"));
                    let mut ext = Dict::new();
                    put(&mut ext, "M0", Object::Dict(gs));
                    put(&mut res, "ExtGState", Object::Dict(ext));
                    body.push_str(&format!("/M0 gs {} rg\n", rgb(color)));
                }
                // Zigzag steps per quad, so that all of them stay bounded.
                let max = MAX_POINTS.checked_div(q.len()).unwrap_or(0).max(4);
                for quad @ [ul, ur, ll, lr] in q {
                    let hgt = ((ul.0 - ll.0).powi(2) + (ul.1 - ll.1).powi(2)).sqrt();
                    match sub {
                        "Highlight" => {
                            path(&mut body, &[*ul, *ur, *lr, *ll], true);
                            body.push_str("f\n");
                        }
                        _ => {
                            let zigzag = sub == "Squiggly";
                            let t = if sub == "Underline" { 0.07 } else { 0.5 };
                            let thick = if zigzag { 0.05 } else { 0.07 };
                            let lerp =
                                |a: Point, b: Point| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                            body.push_str(&format!(
                                "{} RG {} w\n",
                                rgb(color),
                                fmt((hgt * thick).clamp(0.5, 1e6))
                            ));
                            if zigzag {
                                squiggle(&mut body, quad, hgt, max);
                            } else {
                                path(&mut body, &[lerp(*ll, *ul), lerp(*lr, *ur)], false);
                            }
                            body.push_str("S\n");
                        }
                    }
                }
                bounds(q.iter().flatten().copied(), 1.0).unwrap_or_default()
            }
            AnnotKind::Ink(strokes) => {
                need(
                    strokes.iter().any(|s| !s.is_empty()),
                    "ink needs at least one point",
                )?;
                put(&mut d, "Subtype", name("Ink"));
                put(
                    &mut d,
                    "InkList",
                    Object::Array(
                        strokes
                            .iter()
                            .map(|s| {
                                nums(&s.iter().flat_map(|(x, y)| [*x, *y]).collect::<Vec<_>>())
                            })
                            .collect(),
                    ),
                );
                body.push_str(&stroke);
                for s in strokes.iter().filter(|s| !s.is_empty()) {
                    if let [p] = s[..] {
                        // A dot shows only with round caps.
                        body.push_str(if dashed { "q 1 J [] 0 d\n" } else { "" });
                        path(&mut body, &[p, p], false);
                        body.push_str(if dashed { "S Q\n" } else { "S\n" });
                    } else {
                        path(&mut body, s, false);
                        body.push_str("S\n");
                    }
                }
                bounds(strokes.iter().flatten().copied(), half + 1.0).unwrap_or_default()
            }
            AnnotKind::Square(r) | AnnotKind::Circle(r) => {
                let r = norm(*r);
                let circle = matches!(annot.kind, AnnotKind::Circle(_));
                put(
                    &mut d,
                    "Subtype",
                    name(if circle { "Circle" } else { "Square" }),
                );
                body.push_str(&stroke);
                let op = fill_op(&mut body);
                let mut inner = [r[0] + half, r[1] + half, r[2] - half, r[3] - half];
                if cloud > 0 {
                    // Scallops bulge outward to the rectangle's edge.
                    let side = (r[2] - r[0]).min(r[3] - r[1]);
                    let dd = cloud_size(cloud, side);
                    let i = (dd / 2.0 + half).min((side / 2.0 - 1e-3).max(0.0));
                    inner = [r[0] + i, r[1] + i, r[2] - i, r[3] - i];
                    let pts = if circle {
                        ext::ellipse_points(inner, dd)
                    } else {
                        vec![
                            (inner[0], inner[1]),
                            (inner[2], inner[1]),
                            (inner[2], inner[3]),
                            (inner[0], inner[3]),
                        ]
                    };
                    ext::cloud(&mut body, &pts, dd);
                } else if circle {
                    ellipse(&mut body, inner);
                } else {
                    body.push_str(&format!(
                        "{} {} {} {} re\n",
                        fmt(inner[0]),
                        fmt(inner[1]),
                        fmt(inner[2] - inner[0]),
                        fmt(inner[3] - inner[1])
                    ));
                }
                body.push_str(op);
                r
            }
            AnnotKind::Line(a, b) => {
                put(&mut d, "Subtype", name("Line"));
                put(&mut d, "L", nums(&[a.0, a.1, b.0, b.1]));
                body.push_str(&stroke);
                path(&mut body, &[*a, *b], false);
                body.push_str("S\n");
                solid(&mut body);
                ext::line_ends(&mut body, &[*a, *b], ends, ext::end_size(w), w, fill);
                bounds([*a, *b].into_iter(), half + 1.0 + le_pad).unwrap_or_default()
            }
            AnnotKind::Polygon(p) | AnnotKind::PolyLine(p) => {
                need(
                    p.len() >= 2,
                    "polygons and polylines need two points or more",
                )?;
                let closed = matches!(annot.kind, AnnotKind::Polygon(_));
                put(
                    &mut d,
                    "Subtype",
                    name(if closed { "Polygon" } else { "PolyLine" }),
                );
                put(
                    &mut d,
                    "Vertices",
                    nums(&p.iter().flat_map(|(x, y)| [*x, *y]).collect::<Vec<_>>()),
                );
                body.push_str(&stroke);
                let op = if closed { fill_op(&mut body) } else { "S\n" };
                let mut pad = half + 1.0 + le_pad;
                if closed && cloud > 0 {
                    let b = bounds(p.iter().copied(), 0.0).unwrap_or_default();
                    let dd = cloud_size(cloud, (b[2] - b[0]).min(b[3] - b[1]).max(3.0));
                    ext::cloud(&mut body, p, dd);
                    pad += dd / 2.0;
                } else {
                    path(&mut body, p, closed);
                }
                body.push_str(op);
                if !closed {
                    solid(&mut body);
                    ext::line_ends(&mut body, p, ends, ext::end_size(w), w, fill);
                }
                bounds(p.iter().copied(), pad).unwrap_or_default()
            }
            AnnotKind::FreeText { rect, text, size } => {
                let r = norm(*rect);
                let size = size.clamp(1.0, 500.0);
                put(&mut d, "Subtype", name("FreeText"));
                put(
                    &mut d,
                    "DA",
                    Object::String(PdfString {
                        bytes: format!("/Helv {} Tf {} rg", fmt(size), rgb(color)).into_bytes(),
                        hex: false,
                    }),
                );
                if annot.contents.is_none() {
                    put(&mut d, "Contents", text_string(text));
                }
                put(&mut res, "Font", font_res("Helvetica"));
                need(
                    matches!(annot.callout.len(), 0 | 2 | 3),
                    "a callout line has 2 or 3 points",
                )?;
                if let Some(f) = fill {
                    body.push_str(&format!(
                        "{} rg {} {} {} {} re f\n",
                        rgb(f),
                        fmt(r[0]),
                        fmt(r[1]),
                        fmt(r[2] - r[0]),
                        fmt(r[3] - r[1])
                    ));
                }
                let callout = &annot.callout;
                if !callout.is_empty() {
                    body.push_str(&stroke);
                    if w > 0.0 {
                        body.push_str(&format!(
                            "{} {} {} {} re S\n",
                            fmt(r[0] + half),
                            fmt(r[1] + half),
                            fmt(r[2] - r[0] - w),
                            fmt(r[3] - r[1] - w)
                        ));
                    }
                    path(&mut body, callout, false);
                    body.push_str("S\n");
                    solid(&mut body);
                    ext::line_ends(
                        &mut body,
                        callout,
                        [ends[0], LineEnd::None],
                        ext::end_size(w),
                        w,
                        None,
                    );
                }
                let pad = 2.0;
                let iw = r[2] - r[0] - 2.0 * pad;
                let width = |b: &[u8]| {
                    b.iter().map(|c| glyph_width(*c, false)).sum::<f64>() * size / 1000.0
                };
                let mut rows: Vec<Vec<u8>> = Vec::new();
                for para in text.split('\n') {
                    let (enc, _) = win_ansi(para);
                    let mut row: Vec<u8> = Vec::new();
                    for word in enc.split(|c| *c == b' ') {
                        let mut cand = row.clone();
                        if !cand.is_empty() {
                            cand.push(b' ');
                        }
                        cand.extend_from_slice(word);
                        if width(&cand) > iw && !row.is_empty() {
                            rows.push(std::mem::take(&mut row));
                            row = word.to_vec();
                        } else {
                            row = cand;
                        }
                    }
                    rows.push(row);
                }
                body.push_str(&format!(
                    "{} {} {} {} re W n\nBT /Helv {} Tf {} rg\n",
                    fmt(r[0]),
                    fmt(r[1]),
                    fmt(r[2] - r[0]),
                    fmt(r[3] - r[1]),
                    fmt(size),
                    rgb(color)
                ));
                let lead = size * 1.15;
                let mut y = r[3] - pad - size * 0.9;
                for row in rows {
                    if y < r[1] - size {
                        break;
                    }
                    body.push_str(&format!(
                        "1 0 0 1 {} {} Tm ({}) Tj\n",
                        fmt(r[0] + pad),
                        fmt(y),
                        lit(&row)
                    ));
                    y -= lead;
                }
                body.push_str("ET\n");
                if callout.is_empty() {
                    r
                } else {
                    // The rectangle holds the line too; `/RD` gives the
                    // text box inside it.
                    let pad = half
                        + 1.0
                        + if ends[0] == LineEnd::None {
                            0.0
                        } else {
                            le_pad
                        };
                    let all = callout.iter().copied().chain([(r[0], r[1]), (r[2], r[3])]);
                    let o = bounds(all, pad).unwrap_or(r);
                    put(&mut d, "IT", name("FreeTextCallout"));
                    put(
                        &mut d,
                        "CL",
                        nums(
                            &callout
                                .iter()
                                .flat_map(|(x, y)| [*x, *y])
                                .collect::<Vec<_>>(),
                        ),
                    );
                    put(
                        &mut d,
                        "RD",
                        nums(&[r[0] - o[0], o[3] - r[3], o[2] - r[2], r[1] - o[1]]),
                    );
                    o
                }
            }
            AnnotKind::Stamp { rect, name: n } => {
                let Some((_, label, _)) = ext::STAMPS.iter().find(|s| s.0 == n) else {
                    return Err(invalid("unknown stamp name"));
                };
                let r = norm(*rect);
                put(&mut d, "Subtype", name("Stamp"));
                put(&mut d, "Name", name(n));
                put(&mut res, "Font", font_res("Helvetica-Bold"));
                body.push_str(&ext::stamp(r, label, color, w, fill));
                r
            }
            AnnotKind::ImageStamp { rect, image, fit } => {
                let r = norm(*rect);
                need(
                    r[2] > r[0] && r[3] > r[1],
                    "an image stamp needs a rectangle with an area",
                )?;
                let (im, fr, orient) =
                    self.fitted_image(image, Rect::new(r[0], r[1], r[2], r[3]), *fit)?;
                put(&mut d, "Subtype", name("Stamp"));
                let mut xo = Dict::new();
                put(&mut xo, "Im0", Object::Ref(im));
                put(&mut res, "XObject", Object::Dict(xo));
                let place = [fr.x1 - fr.x0, 0.0, 0.0, fr.y1 - fr.y0, fr.x0, fr.y0];
                let ctm = concat(&orientation(orient), &place);
                let ctm: Vec<String> = ctm.iter().map(|v| fmt(*v)).collect();
                body.push_str(&format!("{} cm /Im0 Do\n", ctm.join(" ")));
                [fr.x0, fr.y0, fr.x1, fr.y1]
            }
            AnnotKind::Caret { rect, paragraph } => {
                let r = norm(*rect);
                put(&mut d, "Subtype", name("Caret"));
                put(&mut d, "Sy", name(if *paragraph { "P" } else { "None" }));
                body.push_str(&format!("{} rg\n", rgb(color)));
                body.push_str(&ext::caret(r));
                r
            }
            AnnotKind::FileAttachment {
                at: (x, y),
                file_name,
                data,
                icon,
                mime,
            } => {
                need(!file_name.is_empty(), "the attached file needs a name")?;
                need(
                    ext::ICONS.contains(&icon.as_str()),
                    "icon is PushPin, GraphPushPin, Paperclip or Tag",
                )?;
                let opts = AttachOptions {
                    mime: mime.clone(),
                    ..AttachOptions::default()
                };
                let fs = self.new_filespec(file_name, data, &opts)?;
                put(&mut d, "Subtype", name("FileAttachment"));
                put(&mut d, "Name", name(icon));
                put(&mut d, "FS", Object::Ref(fs));
                body.push_str(&ext::icon(icon, *x, *y, color));
                [*x, *y, x + 20.0, y + 20.0]
            }
            AnnotKind::Popup { .. } | AnnotKind::Reply { .. } => {
                return Err(invalid("pop-ups and replies are added, not built"));
            }
        };
        if !rect.iter().all(|v| v.is_finite()) {
            return Err(invalid("annotation numbers must be finite"));
        }
        if let (Some(f), true) = (
            fill,
            matches!(
                annot.kind,
                AnnotKind::Square(_)
                    | AnnotKind::Circle(_)
                    | AnnotKind::Polygon(_)
                    | AnnotKind::Line(..)
                    | AnnotKind::PolyLine(_)
                    | AnnotKind::Stamp { .. }
            ),
        ) {
            put(&mut d, "IC", nums(&f));
        }
        let has_le = matches!(annot.kind, AnnotKind::Line(..) | AnnotKind::PolyLine(_));
        if has_le && ends.iter().any(|e| *e != LineEnd::None) {
            put(
                &mut d,
                "LE",
                Object::Array(ends.iter().map(|e| name(e.name())).collect()),
            );
        } else if ends[0] != LineEnd::None && !annot.callout.is_empty() {
            put(&mut d, "LE", name(ends[0].name()));
        }
        if cloud > 0
            && matches!(
                annot.kind,
                AnnotKind::Square(_) | AnnotKind::Circle(_) | AnnotKind::Polygon(_)
            )
        {
            let mut be = Dict::new();
            put(&mut be, "S", name("C"));
            put(&mut be, "I", Object::Integer(i64::from(cloud)));
            put(&mut d, "BE", Object::Dict(be));
        }
        if takes_dash(annot) || matches!(annot.kind, AnnotKind::Stamp { .. }) {
            let mut bs = Dict::new();
            put(&mut bs, "W", Object::Real(w));
            if dashed {
                put(&mut bs, "S", name("D"));
                put(&mut bs, "D", nums(&annot.dash));
            }
            put(&mut d, "BS", Object::Dict(bs));
        }
        put(&mut d, "Rect", nums(&rect));
        if opacity < 1.0 {
            put(&mut d, "CA", Object::Real(opacity));
            let ext = match res.get(b"ExtGState") {
                Some(Object::Dict(e)) => e.clone(),
                _ => Dict::new(),
            };
            let mut ext = ext;
            let mut gs = Dict::new();
            put(&mut gs, "CA", Object::Real(opacity));
            put(&mut gs, "ca", Object::Real(opacity));
            put(&mut ext, "A0", Object::Dict(gs));
            put(&mut res, "ExtGState", Object::Dict(ext));
            body.insert_str(0, "/A0 gs\n");
        }
        self.text_keys(&mut d, annot);

        let mut sd = Dict::new();
        put(&mut sd, "Type", name("XObject"));
        put(&mut sd, "Subtype", name("Form"));
        put(&mut sd, "BBox", nums(&rect));
        put(&mut sd, "Resources", Object::Dict(res));
        let ap = self.add(Object::Stream(Box::new(Stream {
            dict: sd,
            data: StreamData::Owned {
                bytes: format!("q\n{body}Q\n").into_bytes(),
                encoded: false,
            },
        })))?;
        let mut apd = Dict::new();
        put(&mut apd, "N", Object::Ref(ap));
        put(&mut d, "AP", Object::Dict(apd));
        Ok(d)
    }
}
