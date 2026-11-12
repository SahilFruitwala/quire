//! Adding markup annotations (D32): sticky notes, text markup, ink,
//! shapes and free text, each with a generated appearance stream.
//!
//! Geometry is in the page's default user space (points, origin at the
//! lower-left of the media box, before `/Rotate`). Appearances are drawn
//! in page coordinates: `/BBox` equals `/Rect` and there is no `/Matrix`.

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{fmt, glyph_width, lit, text_string, win_ansi};
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};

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
}

impl Annotation {
    pub fn new(kind: AnnotKind) -> Self {
        Annotation {
            kind,
            color: [1.0, 0.82, 0.0],
            fill: None,
            opacity: 1.0,
            width: 1.0,
            author: None,
            contents: None,
            modified: None,
        }
    }
}

fn invalid(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.to_owned())
}

fn nums(v: &[f64]) -> Object {
    Object::Array(v.iter().map(|x| Object::Real(*x)).collect())
}

fn name(s: &str) -> Object {
    Object::Name(Name::from(s))
}

fn rgb(c: [f64; 3]) -> String {
    format!("{} {} {}", fmt(c[0]), fmt(c[1]), fmt(c[2]))
}

fn norm(r: [f64; 4]) -> [f64; 4] {
    [
        r[0].min(r[2]),
        r[1].min(r[3]),
        r[0].max(r[2]),
        r[1].max(r[3]),
    ]
}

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

fn path(out: &mut String, pts: &[Point], close: bool) {
    for (i, (x, y)) in pts.iter().enumerate() {
        let op = if i == 0 { "m" } else { "l" };
        out.push_str(&format!("{} {} {op}\n", fmt(*x), fmt(*y)));
    }
    if close {
        out.push_str("h\n");
    }
}

fn ellipse(out: &mut String, r: [f64; 4]) {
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

fn finite(a: &Annotation) -> bool {
    let mut ok = a
        .color
        .iter()
        .chain(a.fill.iter().flatten())
        .all(|v| v.is_finite())
        && a.opacity.is_finite()
        && a.width.is_finite();
    let mut pt = |p: &Point| ok &= p.0.is_finite() && p.1.is_finite();
    match &a.kind {
        AnnotKind::Note(p) => pt(p),
        AnnotKind::Highlight(q) | AnnotKind::Underline(q) | AnnotKind::StrikeOut(q) => {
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
    }
    ok
}

fn count(k: &AnnotKind) -> usize {
    match k {
        AnnotKind::Highlight(q) | AnnotKind::Underline(q) | AnnotKind::StrikeOut(q) => {
            q.len().saturating_mul(4)
        }
        AnnotKind::Ink(s) => s.iter().map(Vec::len).fold(0, usize::saturating_add),
        AnnotKind::Polygon(p) | AnnotKind::PolyLine(p) => p.len(),
        _ => 2,
    }
}

impl Document {
    /// Add `annot` to page `page` (0-based) and return its object id.
    pub fn add_annotation(&mut self, page: usize, annot: &Annotation) -> Result<ObjId> {
        let pg = self
            .page_tree()?
            .pages
            .get(page)
            .cloned()
            .ok_or_else(|| invalid("page index out of range"))?;
        if !finite(annot) {
            return Err(invalid("annotation numbers must be finite"));
        }
        if count(&annot.kind) > MAX_POINTS {
            return Err(invalid("too many points in one annotation"));
        }
        let color = annot.color.map(|v| v.clamp(0.0, 1.0));
        let fill = annot.fill.map(|c| c.map(|v| v.clamp(0.0, 1.0)));
        let opacity = annot.opacity.clamp(0.0, 1.0);
        let w = annot.width.clamp(0.0, 1000.0);
        let half = w / 2.0;

        let mut d = Dict::new();
        d.insert(Name::from("Type"), name("Annot"));
        d.insert(Name::from("F"), Object::Integer(4));
        d.insert(Name::from("P"), Object::Ref(pg.id));
        d.insert(Name::from("C"), nums(&color));
        let mut body = String::new();
        let mut res = Dict::new();
        let stroke = format!("{} RG {} w 1 J 1 j\n", rgb(color), fmt(w));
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
                d.insert(Name::from("Subtype"), name("Text"));
                d.insert(Name::from("Name"), name("Note"));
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
            AnnotKind::Highlight(q) | AnnotKind::Underline(q) | AnnotKind::StrikeOut(q) => {
                need(!q.is_empty(), "text markup needs at least one quad")?;
                let sub = match &annot.kind {
                    AnnotKind::Highlight(_) => "Highlight",
                    AnnotKind::Underline(_) => "Underline",
                    _ => "StrikeOut",
                };
                d.insert(Name::from("Subtype"), name(sub));
                let flat: Vec<f64> = q.iter().flatten().flat_map(|(x, y)| [*x, *y]).collect();
                d.insert(Name::from("QuadPoints"), nums(&flat));
                if sub == "Highlight" {
                    let mut gs = Dict::new();
                    gs.insert(Name::from("BM"), name("Multiply"));
                    let mut ext = Dict::new();
                    ext.insert(Name::from("M0"), Object::Dict(gs));
                    res.insert(Name::from("ExtGState"), Object::Dict(ext));
                    body.push_str(&format!("/M0 gs {} rg\n", rgb(color)));
                }
                for [ul, ur, ll, lr] in q {
                    let hgt = ((ul.0 - ll.0).powi(2) + (ul.1 - ll.1).powi(2)).sqrt();
                    match sub {
                        "Highlight" => {
                            path(&mut body, &[*ul, *ur, *lr, *ll], true);
                            body.push_str("f\n");
                        }
                        _ => {
                            let t = if sub == "Underline" { 0.07 } else { 0.5 };
                            let lerp =
                                |a: Point, b: Point| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                            body.push_str(&format!(
                                "{} RG {} w\n",
                                rgb(color),
                                fmt((hgt * 0.07).max(0.5))
                            ));
                            path(&mut body, &[lerp(*ll, *ul), lerp(*lr, *ur)], false);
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
                d.insert(Name::from("Subtype"), name("Ink"));
                d.insert(
                    Name::from("InkList"),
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
                    if s.len() == 1 {
                        let p = s.first().copied().unwrap_or_default();
                        path(&mut body, &[p, p], false);
                    } else {
                        path(&mut body, s, false);
                    }
                    body.push_str("S\n");
                }
                bounds(strokes.iter().flatten().copied(), half + 1.0).unwrap_or_default()
            }
            AnnotKind::Square(r) | AnnotKind::Circle(r) => {
                let r = norm(*r);
                let circle = matches!(annot.kind, AnnotKind::Circle(_));
                d.insert(
                    Name::from("Subtype"),
                    name(if circle { "Circle" } else { "Square" }),
                );
                body.push_str(&stroke);
                let op = fill_op(&mut body);
                let inner = [r[0] + half, r[1] + half, r[2] - half, r[3] - half];
                if circle {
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
                d.insert(Name::from("Subtype"), name("Line"));
                d.insert(Name::from("L"), nums(&[a.0, a.1, b.0, b.1]));
                body.push_str(&stroke);
                path(&mut body, &[*a, *b], false);
                body.push_str("S\n");
                bounds([*a, *b].into_iter(), half + 1.0).unwrap_or_default()
            }
            AnnotKind::Polygon(p) | AnnotKind::PolyLine(p) => {
                need(
                    p.len() >= 2,
                    "polygons and polylines need two points or more",
                )?;
                let closed = matches!(annot.kind, AnnotKind::Polygon(_));
                d.insert(
                    Name::from("Subtype"),
                    name(if closed { "Polygon" } else { "PolyLine" }),
                );
                d.insert(
                    Name::from("Vertices"),
                    nums(&p.iter().flat_map(|(x, y)| [*x, *y]).collect::<Vec<_>>()),
                );
                body.push_str(&stroke);
                let op = if closed { fill_op(&mut body) } else { "S\n" };
                path(&mut body, p, closed);
                body.push_str(op);
                bounds(p.iter().copied(), half + 1.0).unwrap_or_default()
            }
            AnnotKind::FreeText { rect, text, size } => {
                let r = norm(*rect);
                let size = size.clamp(1.0, 500.0);
                d.insert(Name::from("Subtype"), name("FreeText"));
                d.insert(
                    Name::from("DA"),
                    Object::String(PdfString {
                        bytes: format!("/Helv {} Tf {} rg", fmt(size), rgb(color)).into_bytes(),
                        hex: false,
                    }),
                );
                if annot.contents.is_none() {
                    d.insert(Name::from("Contents"), text_string(text));
                }
                let mut font = Dict::new();
                font.insert(Name::from("Type"), name("Font"));
                font.insert(Name::from("Subtype"), name("Type1"));
                font.insert(Name::from("BaseFont"), name("Helvetica"));
                font.insert(Name::from("Encoding"), name("WinAnsiEncoding"));
                let mut fonts = Dict::new();
                fonts.insert(Name::from("Helv"), Object::Dict(font));
                res.insert(Name::from("Font"), Object::Dict(fonts));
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
                r
            }
        };
        if !rect.iter().all(|v| v.is_finite()) {
            return Err(invalid("annotation numbers must be finite"));
        }
        if let (Some(f), true) = (
            fill,
            matches!(
                annot.kind,
                AnnotKind::Square(_) | AnnotKind::Circle(_) | AnnotKind::Polygon(_)
            ),
        ) {
            d.insert(Name::from("IC"), nums(&f));
        }
        if matches!(
            annot.kind,
            AnnotKind::Square(_)
                | AnnotKind::Circle(_)
                | AnnotKind::Line(..)
                | AnnotKind::Polygon(_)
                | AnnotKind::PolyLine(_)
                | AnnotKind::Ink(_)
        ) {
            let mut bs = Dict::new();
            bs.insert(Name::from("W"), Object::Real(w));
            d.insert(Name::from("BS"), Object::Dict(bs));
        }
        d.insert(Name::from("Rect"), nums(&rect));
        if opacity < 1.0 {
            d.insert(Name::from("CA"), Object::Real(opacity));
            let ext = match res.get(b"ExtGState") {
                Some(Object::Dict(e)) => e.clone(),
                _ => Dict::new(),
            };
            let mut ext = ext;
            let mut gs = Dict::new();
            gs.insert(Name::from("CA"), Object::Real(opacity));
            gs.insert(Name::from("ca"), Object::Real(opacity));
            ext.insert(Name::from("A0"), Object::Dict(gs));
            res.insert(Name::from("ExtGState"), Object::Dict(ext));
            body.insert_str(0, "/A0 gs\n");
        }
        for (key, v) in [("T", &annot.author), ("Contents", &annot.contents)] {
            if let Some(v) = v {
                d.insert(Name::from(key), text_string(v));
            }
        }
        if let Some(m) = &annot.modified {
            d.insert(
                Name::from("M"),
                Object::String(PdfString {
                    bytes: m.as_bytes().to_vec(),
                    hex: false,
                }),
            );
        }

        let mut sd = Dict::new();
        sd.insert(Name::from("Type"), name("XObject"));
        sd.insert(Name::from("Subtype"), name("Form"));
        sd.insert(Name::from("BBox"), nums(&rect));
        sd.insert(Name::from("Resources"), Object::Dict(res));
        let ap = self.add(Object::Stream(Stream {
            dict: sd,
            data: StreamData::Owned {
                bytes: format!("q\n{body}Q\n").into_bytes(),
                encoded: false,
            },
        }))?;
        let mut apd = Dict::new();
        apd.insert(Name::from("N"), Object::Ref(ap));
        d.insert(Name::from("AP"), Object::Dict(apd));
        let id = self.add(Object::Dict(d))?;

        // Append to the page's /Annots (an indirect array is rewritten in
        // place so other references to it stay valid).
        let Some(mut pd) = self.get(pg.id)?.as_dict().cloned() else {
            return Err(Error::new(ErrorKind::Internal, "page is not a dictionary"));
        };
        match pd.get(b"Annots") {
            Some(Object::Ref(r)) => {
                let r = *r;
                let mut a = match self.get(r)? {
                    Object::Array(a) => a.clone(),
                    _ => Vec::new(),
                };
                a.push(Object::Ref(id));
                self.set(r, Object::Array(a));
            }
            Some(Object::Array(a)) => {
                let mut a = a.clone();
                a.push(Object::Ref(id));
                pd.insert(Name::from("Annots"), Object::Array(a));
                self.set(pg.id, Object::Dict(pd));
            }
            _ => {
                pd.insert(Name::from("Annots"), Object::Array(vec![Object::Ref(id)]));
                self.set(pg.id, Object::Dict(pd));
            }
        }
        Ok(id)
    }
}
