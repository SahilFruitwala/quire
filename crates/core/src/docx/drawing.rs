//! A page's lines, shapes, images and glyph places, read back from the SVG
//! Quire writes of it (`render/svg.rs`), in one pass. The ruled lines are
//! the ones `render/lines.rs` finds, by the rules of its own `Segments`.
//! Anything malformed is skipped: what was read is returned.

mod parse;

use std::collections::HashMap;

use crate::content::Matrix;
use crate::render::lines::{Bounds, Segments, Sub, THIN};
use crate::tables::Ruled;

pub(super) use self::parse::inked;
use self::parse::{
    attr, attr_number, base64, colour, cut, id, matrix, number, opaque, rectangle, rounded,
    subpaths,
};

/// Most shapes, drawn line pieces, image uses and glyphs kept.
const MAX_SHAPES: usize = 100_000;
const MAX_STROKES: usize = 100_000;
const MAX_IMAGES: usize = 20_000;
const MAX_GLYPHS: usize = 2_000_000;
/// Deepest nesting of groups followed.
const MAX_GROUPS: usize = 256;
/// Height of a band of glyph origins, and most bands one lookup reads.
const BAND: f64 = 4.0;
const MAX_BANDS: f64 = 512.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// An axis-aligned rectangle.
    Rect,
    /// A thin straight line along an axis.
    Rule,
    Other,
}

/// One subpath that was painted.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shape {
    /// `[x0 y0 x1 y1]`, cut to the clip.
    pub bbox: Bounds,
    pub fill: Option<u32>,
    /// Colour and width on the page.
    pub stroke: Option<(u32, f64)>,
    pub alpha: f64,
    pub kind: Kind,
}

/// A straight piece of a drawn line along an axis: a stroked segment, or a
/// thin filled shape.
#[derive(Debug, Clone, Copy)]
pub(super) struct Stroke {
    pub horizontal: bool,
    /// Its position across, and its ends along.
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub width: f64,
    pub colour: u32,
}

/// One use of an image.
#[derive(Debug, Clone, Copy)]
pub(super) struct Image {
    pub id: u32,
    /// Pixels (x right, y down, one unit each) to the page.
    pub m: Matrix,
    /// Where it shows: its box cut to the clip.
    pub bbox: Bounds,
    /// Not rotated, skewed or mirrored.
    pub upright: bool,
    /// Shows as its own pixels: opaque, all of it, under no mask or blend.
    pub plain: bool,
}

/// An image's size, and its PNG as base64.
#[derive(Debug, Clone, Copy)]
struct Def<'a> {
    width: f64,
    height: f64,
    data: &'a str,
}

/// Where glyphs were drawn, by bands of the page's height.
#[derive(Debug, Default)]
pub(super) struct Origins {
    /// `(band, x, y, fill)`, sorted.
    list: Vec<(i64, f64, f64, Option<u32>)>,
}

#[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)] // f64 only
impl Origins {
    fn band(y: f64) -> i64 {
        (y / BAND).floor() as i64
    }

    pub fn push(&mut self, x: f64, y: f64, fill: Option<u32>) {
        if self.list.len() < MAX_GLYPHS && x.is_finite() && y.is_finite() {
            self.list.push((Self::band(y), x, y, fill));
        }
    }

    /// Forget the glyphs under `b`: what was painted over them hides them.
    pub fn cover(&mut self, b: Bounds) {
        self.list
            .retain(|g| !(g.1 >= b[0] && g.1 <= b[2] && g.2 >= b[1] && g.2 <= b[3]));
    }

    pub fn sort(&mut self) {
        self.list
            .sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    }

    /// The fill of the glyph drawn nearest the point and within `radius` of
    /// it, when one was.
    pub fn fill_near(&self, x: f64, y: f64, radius: f64) -> Option<Option<u32>> {
        if !(x.is_finite() && y.is_finite() && radius >= 0.0) {
            return None;
        }
        let radius = radius.min(MAX_BANDS * BAND / 2.0);
        let (first, last) = (Self::band(y - radius), Self::band(y + radius));
        let near = (first..=last).flat_map(|band| {
            let from = self
                .list
                .partition_point(|g| (g.0, g.1) < (band, x - radius));
            self.list
                .get(from..)
                .unwrap_or_default()
                .iter()
                .take_while(move |g| g.0 == band && g.1 <= x + radius)
        });
        near.map(|g| ((g.1 - x).hypot(g.2 - y), g.3))
            .filter(|g| g.0 <= radius)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|g| g.1)
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn map(&mut self, f: impl Fn(f64, f64) -> (f64, f64)) {
        for g in &mut self.list {
            let (x, y) = f(g.1, g.2);
            *g = (Self::band(y), x, y, g.3);
        }
        self.sort();
    }
}

/// What a page draws.
#[derive(Default)]
pub(super) struct Drawing<'a> {
    pub ruled: Ruled,
    pub shapes: Vec<Shape>,
    pub strokes: Vec<Stroke>,
    pub images: Vec<Image>,
    pub glyphs: Origins,
    defs: HashMap<u32, Def<'a>>,
}

impl Drawing<'_> {
    /// The PNG file of image `id`.
    pub fn png(&self, id: u32) -> Option<Vec<u8>> {
        base64(self.defs.get(&id)?.data)
    }
}

#[derive(Clone, Copy)]
struct Group {
    clip: Bounds,
    alpha: f64,
    /// Under no mask or blend.
    plain: bool,
}

struct Reader<'a> {
    out: Drawing<'a>,
    segments: Segments,
    clips: HashMap<u32, Bounds>,
    groups: Vec<Group>,
    /// Groups past the depth limit, whose ends are to be ignored.
    deeper: usize,
    sub: Sub,
    /// Large pictures that have hidden the text under them.
    covers: u8,
}

impl<'a> Reader<'a> {
    fn page(&self) -> Bounds {
        [0.0, 0.0, self.segments.width, self.segments.height]
    }

    fn group(&self) -> Group {
        self.groups.last().copied().unwrap_or(Group {
            clip: self.page(),
            alpha: 1.0,
            plain: true,
        })
    }

    fn defs(&mut self, text: &'a str) {
        let mut rest = text;
        while let Some(at) = rest.find('<') {
            rest = rest.get(at..).unwrap_or_default();
            let Some(end) = rest.find('>') else { return };
            let tag = rest.get(..end).unwrap_or_default();
            rest = rest.get(end..).unwrap_or_default();
            if tag.starts_with("<clipPath ") {
                rest = self.clip_path(tag, rest);
            } else if tag.starts_with("<image ") {
                self.image_def(tag);
            } else if tag.starts_with("<mask ") {
                let Some(end) = rest.find("</mask>") else {
                    return;
                };
                rest = rest.get(end..).unwrap_or_default();
            }
        }
    }

    /// Note the bounds of a `<clipPath>`, within those of the clip it names.
    fn clip_path(&mut self, head: &str, rest: &'a str) -> &'a str {
        let end = rest.find("</clipPath>").unwrap_or(rest.len());
        let inner = rest.get(..end).unwrap_or_default();
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        if let Some(path) = inner.find("<path ").and_then(|i| inner.get(i..))
            && let Some(d) = attr(path, "d")
        {
            subpaths(d, &mut self.sub, |p| {
                let e = p.extent();
                b = [
                    b[0].min(e[0]),
                    b[1].min(e[1]),
                    b[2].max(e[2]),
                    b[3].max(e[3]),
                ];
            });
        }
        let parent = attr(head, "clip-path")
            .and_then(|p| id(p, 'c'))
            .and_then(|p| self.clips.get(&p).copied())
            .unwrap_or_else(|| self.page());
        if let Some(n) = attr(head, "id").and_then(|s| id(s, 'c')) {
            let bounds = [
                b[0].max(parent[0]),
                b[1].max(parent[1]),
                b[2].min(parent[2]),
                b[3].min(parent[3]),
            ];
            self.clips.insert(n, bounds);
        }
        rest.get(end..).unwrap_or_default()
    }

    fn image_def(&mut self, tag: &'a str) {
        let n = attr(tag, "id").and_then(|s| id(s, 'i'));
        let width = attr_number(tag, "width");
        let height = attr_number(tag, "height");
        let data = attr(tag, "xlink:href").and_then(|s| s.strip_prefix("data:image/png;base64,"));
        if let (Some(n), Some(width), Some(height), Some(data)) = (n, width, height, data) {
            self.out.defs.insert(
                n,
                Def {
                    width,
                    height,
                    data,
                },
            );
        }
    }

    fn open_group(&mut self, tag: &str) {
        if self.groups.len() >= MAX_GROUPS {
            self.deeper = self.deeper.saturating_add(1);
            return;
        }
        let mut g = self.group();
        if let Some(c) = attr(tag, "clip-path")
            .and_then(|s| id(s, 'c'))
            .and_then(|c| self.clips.get(&c))
        {
            g.clip = [
                g.clip[0].max(c[0]),
                g.clip[1].max(c[1]),
                g.clip[2].min(c[2]),
                g.clip[3].min(c[3]),
            ];
        }
        let alpha = attr_number(tag, "opacity").unwrap_or(1.0);
        // Hidden is judged group by group, as the line reader does.
        g.alpha = if alpha < 0.02 || g.alpha == 0.0 {
            0.0
        } else {
            g.alpha * alpha
        };
        if attr(tag, "mask").is_some() || tag.contains("mix-blend-mode") || g.alpha < 0.98 {
            g.plain = false;
        }
        self.groups.push(g);
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn path(&mut self, tag: &str) {
        let group = self.group();
        let Some(d) = attr(tag, "d").filter(|_| group.alpha > 0.0) else {
            return;
        };
        let mut sub = std::mem::take(&mut self.sub);
        match attr(tag, "stroke") {
            None => {
                let fill = attr(tag, "fill").and_then(colour);
                let alpha = attr_number(tag, "fill-opacity").unwrap_or(1.0);
                if let Some(fill) = fill.filter(|_| alpha >= 0.02) {
                    // One outline inside another may be a ring, whose
                    // outer edge is no filled box.
                    let alone = d.bytes().filter(|&b| b == b'M').count() == 1;
                    subpaths(d, &mut sub, |p| {
                        self.filled(p, group, fill, alpha * group.alpha, alone);
                    });
                }
            }
            Some(stroke) => {
                let alpha = attr_number(tag, "stroke-opacity").unwrap_or(1.0);
                let m = matrix(tag).unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
                let width = attr_number(tag, "stroke-width").unwrap_or(1.0);
                let wide = width * (m[0] * m[3] - m[1] * m[2]).abs().sqrt();
                if let Some(colour) = colour(stroke).filter(|_| alpha >= 0.02) {
                    subpaths(d, &mut sub, |p| {
                        self.stroked(p, &m, group, (colour, wide), alpha * group.alpha);
                    });
                }
            }
        }
        self.sub = sub;
    }

    fn shape(&mut self, shape: Shape) {
        if self.out.shapes.len() < MAX_SHAPES {
            self.out.shapes.push(shape);
        }
    }

    fn drawn_line(&mut self, line: Stroke) {
        if self.out.strokes.len() < MAX_STROKES && line.to - line.from >= 0.5 {
            self.out.strokes.push(line);
        }
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn filled(&mut self, p: &mut Sub, group: Group, fill: u32, alpha: f64, alone: bool) {
        // What a mask, a blend or a see-through group shows is no plain
        // fill: a shadow's black box hardly shows. It is art to be drawn.
        if inked(fill) && group.plain {
            self.segments.fill(p, group.clip);
        }
        let Some(b) = cut(p.extent(), group.clip) else {
            return;
        };
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let kind = if !group.plain {
            Kind::Other
        } else if w.min(h) <= THIN {
            Kind::Rule
        } else if !p.curved && rectangle(&p.points) || alone && rounded(&p.points, b) {
            Kind::Rect
        } else {
            Kind::Other
        };
        if kind == Kind::Rule && inked(fill) && w.max(h) >= 0.5 {
            let horizontal = w >= h;
            self.drawn_line(Stroke {
                horizontal,
                at: if horizontal {
                    f64::midpoint(b[1], b[3])
                } else {
                    f64::midpoint(b[0], b[2])
                },
                from: if horizontal { b[0] } else { b[1] },
                to: if horizontal { b[2] } else { b[3] },
                width: w.min(h),
                colour: fill,
            });
        }
        self.shape(Shape {
            bbox: b,
            fill: Some(fill),
            stroke: None,
            alpha,
            kind,
        });
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn stroked(
        &mut self,
        p: &mut Sub,
        m: &Matrix,
        group: Group,
        (colour, wide): (u32, f64),
        alpha: f64,
    ) {
        // A very thick stroke is a shape, not a rule.
        let ruled = inked(colour) && wide <= 8.0 && group.plain;
        if ruled {
            self.segments.stroke(p, m, group.clip);
        } else {
            for point in &mut p.points {
                let (x, y) = *point;
                *point = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
            }
        }
        if ruled {
            self.stroke_lines(p, group.clip, colour, wide);
        }
        let e = p.extent();
        let half = if wide.is_finite() { wide / 2.0 } else { 0.0 };
        let grown = [e[0] - half, e[1] - half, e[2] + half, e[3] + half];
        let Some(bbox) = cut(grown, group.clip) else {
            return;
        };
        let kind = if !group.plain {
            Kind::Other
        } else if (e[2] - e[0]).min(e[3] - e[1]) <= 0.6 && !p.curved && wide <= 8.0 {
            Kind::Rule
        } else if !p.curved && (p.closed || p.points.len() > 4) && rectangle(&p.points) {
            Kind::Rect
        } else {
            Kind::Other
        };
        self.shape(Shape {
            bbox,
            fill: None,
            stroke: Some((colour, wide)),
            alpha,
            kind,
        });
    }

    /// The straight pieces of a stroked subpath that are close to an axis.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn stroke_lines(&mut self, p: &Sub, clip: Bounds, colour: u32, width: f64) {
        let pairs = p
            .points
            .windows(2)
            .zip(p.straight.iter().skip(1))
            .filter_map(|(w, s)| match w {
                [a, b] if *s => Some((*a, *b)),
                _ => None,
            });
        let closing = (p.closed && p.points.len() > 2)
            .then(|| p.points.last().copied().zip(p.points.first().copied()))
            .flatten();
        for (a, b) in pairs.chain(closing) {
            let (dx, dy) = ((b.0 - a.0).abs(), (b.1 - a.1).abs());
            let horizontal = dy <= f64::max(0.6, dx * 0.01) && dx > dy;
            if !horizontal && !(dx <= f64::max(0.6, dy * 0.01) && dy > dx) {
                continue;
            }
            let (at, from, to, lo, hi, start, end) = if horizontal {
                let at = f64::midpoint(a.1, b.1);
                (
                    at,
                    a.0.min(b.0),
                    a.0.max(b.0),
                    clip[1],
                    clip[3],
                    clip[0],
                    clip[2],
                )
            } else {
                let at = f64::midpoint(a.0, b.0);
                (
                    at,
                    a.1.min(b.1),
                    a.1.max(b.1),
                    clip[0],
                    clip[2],
                    clip[1],
                    clip[3],
                )
            };
            if at >= lo - 0.5 && at <= hi + 0.5 {
                self.drawn_line(Stroke {
                    horizontal,
                    at,
                    from: from.max(start),
                    to: to.min(end),
                    width,
                    colour,
                });
            }
        }
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn use_element(&mut self, tag: &str) {
        let group = self.group();
        if group.alpha <= 0.0 {
            return;
        }
        let (Some(href), Some(m)) = (attr(tag, "xlink:href"), matrix(tag)) else {
            return;
        };
        if id(href, 'g').is_some() {
            if attr_number(tag, "fill-opacity").unwrap_or(1.0) >= 0.02 {
                let fill = attr(tag, "fill").and_then(colour);
                self.out.glyphs.push(m[4], m[5], fill);
            }
            return;
        }
        let Some(n) = id(href, 'i') else { return };
        let alpha = attr_number(tag, "opacity").unwrap_or(1.0) * group.alpha;
        let Some(def) = self.out.defs.get(&n).copied() else {
            return;
        };
        if alpha < 0.02 || self.out.images.len() >= MAX_IMAGES {
            return;
        }
        let corners = [
            (0.0, 0.0),
            (def.width, 0.0),
            (0.0, def.height),
            (def.width, def.height),
        ]
        .map(|(x, y)| crate::content::transform(&m, x, y));
        let mut full = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for (x, y) in corners {
            full = [
                full[0].min(x),
                full[1].min(y),
                full[2].max(x),
                full[3].max(y),
            ];
        }
        let Some(bbox) = cut(full, group.clip).filter(|b| b[2] > b[0] && b[3] > b[1]) else {
            return;
        };
        let area = |b: Bounds| (b[2] - b[0]) * (b[3] - b[1]);
        let upright =
            m[0] > 0.0 && m[3] > 0.0 && m[1].abs() <= 1e-3 * m[0] && m[2].abs() <= 1e-3 * m[3];
        let plain = group.plain && alpha >= 0.98 && area(bbox) >= 0.97 * area(full);
        // A scan laid over its own text layer: the text does not show.
        let page = self.segments.width * self.segments.height;
        if plain && area(bbox) >= 0.5 * page && self.covers < 8 && opaque(def.data) {
            self.covers = self.covers.saturating_add(1);
            self.out.glyphs.cover(bbox);
        }
        self.out.images.push(Image {
            id: n,
            m,
            bbox,
            upright,
            plain,
        });
    }

    fn body(&mut self, svg: &'a str) {
        let mut rest = svg;
        while let Some(at) = rest.find('<') {
            rest = rest.get(at..).unwrap_or_default();
            if rest.starts_with("<defs>") {
                let Some(end) = rest.find("</defs>") else {
                    return;
                };
                self.defs(rest.get(6..end).unwrap_or_default());
                rest = rest.get(end..).unwrap_or_default();
            }
            let Some(end) = rest.find('>') else { return };
            let tag = rest.get(..end).unwrap_or_default();
            if tag.starts_with("<path ") {
                self.path(tag);
            } else if tag.starts_with("<use ") {
                self.use_element(tag);
            } else if tag == "<g" || tag.starts_with("<g ") {
                self.open_group(tag);
            } else if tag == "</g" {
                if self.deeper > 0 {
                    self.deeper = self.deeper.saturating_sub(1);
                } else {
                    self.groups.pop();
                }
            }
            rest = rest.get(end..).unwrap_or_default();
        }
    }
}

/// Read the SVG of a page.
pub(super) fn read(svg: &str) -> Drawing<'_> {
    let head = svg.get(..svg.len().min(600)).unwrap_or(svg);
    let size = head
        .find("viewBox=\"0 0 ")
        .and_then(|i| head.get(i.saturating_add(13)..))
        .and_then(|s| s.get(..s.find('"')?))
        .and_then(|s| s.split_once(' '))
        .and_then(|(w, h)| number(w).zip(number(h)));
    let Some((width, height)) = size else {
        return Drawing::default();
    };
    let mut reader = Reader {
        out: Drawing::default(),
        segments: Segments {
            width,
            height,
            found: Ruled::default(),
        },
        clips: HashMap::new(),
        groups: Vec::new(),
        deeper: 0,
        sub: Sub::default(),
        covers: 0,
    };
    reader.body(svg);
    let mut out = reader.out;
    out.ruled = reader.segments.found;
    out.glyphs.sort();
    out
}
