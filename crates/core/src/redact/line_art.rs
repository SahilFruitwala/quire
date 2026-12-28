//! Remove line art touching a redaction rect (#97).
//!
//! A path-painting operation (fill, stroke or both) is removed when it
//! touches a rect, and so is the path that built it, always whole. A
//! path that is filled touches by its bounds; one that is only stroked
//! (`S`, `s`) by the bounds of one of its segments, so a frame around a
//! rect stays (D242). The bounds take in Bézier control points, and for
//! stroking ops half the line width (scaled by the matrix, times √2 for
//! caps and joins), so they err on the side of removing; long miter
//! spikes are not covered. A path that also sets a clip keeps
//! its construction and `W`, painted with `n` instead, so later content
//! stays clipped as before. A shading painted with `sh` covers the clip
//! region, narrowed by its `/BBox`; with neither it covers the page, and
//! is removed.
//!
//! Only the page's own content is changed; form XObjects come with #98.

use std::collections::HashSet;

use super::{Removed, Target};
use crate::content::{GraphicsState, Op, Rect, number, transform};
use crate::document::Document;
use crate::error::Result;
use crate::object::Object;
use crate::pagetree::Page;
use crate::work;

/// What [`redact_line_art`] removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LineArtRedaction {
    /// Path-painting operations removed (or turned into `n` under a clip).
    pub paths: usize,
    /// `sh` operations removed.
    pub shadings: usize,
}

fn is_construction(op: &[u8]) -> bool {
    matches!(op, b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h")
}

fn is_paint(op: &[u8]) -> bool {
    matches!(
        op,
        b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*"
    )
}

fn strokes(op: &[u8]) -> bool {
    matches!(op, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*")
}

/// How far a stroke under `s` reaches past its path along x and y: half
/// the line width, times √2 for caps and joins, mapped through the matrix.
fn reach(s: &GraphicsState) -> (f64, f64) {
    let d = s.line_width.max(0.0) / 2.0 * std::f64::consts::SQRT_2;
    let [a, b, c, dd, ..] = s.ctm;
    (d * (a.abs() + c.abs()), d * (b.abs() + dd.abs()))
}

/// Whether `b`, grown by `(ex, ey)`, touches a rect.
#[inline(never)]
fn touches(rects: &[Rect], b: &Rect, (ex, ey): (f64, f64)) -> bool {
    // Negated, so a NaN bound (overflowed coordinates) counts as touching.
    rects
        .iter()
        .any(|r| !(b.x0 - ex > r.x1 || b.x1 + ex < r.x0 || b.y0 - ey > r.y1 || b.y1 + ey < r.y0))
}

/// The current path of the walked stream. Each segment is tested as it is
/// built, with the state it runs under: nothing that changes the matrix or
/// the line width belongs inside a path (ISO 32000-1 §8.2), and a path
/// with such an operator in it is unsure (D242).
#[derive(Default)]
struct Path {
    /// The current point, as an empty box in the walk's starting space;
    /// between a curve's points, the box of those so far.
    pen: Option<Rect>,
    /// The subpath's start, in user space.
    start: (f64, f64),
    /// A segment, stroked, touches a rect.
    hit: bool,
    /// A segment couldn't be followed: only the whole bounds count.
    unsure: bool,
}

/// What a point given to [`Path::point`] does.
#[derive(Clone, Copy, PartialEq)]
enum Point {
    /// Starts a subpath.
    Move,
    /// Ends a segment.
    End,
    /// Is a control point of a curve.
    Control,
}

impl Path {
    /// Follow a construction operator, or `s`, reading the last operands
    /// as the state tracker does; `None` if they can't be read.
    ///
    /// `cold`, here and below: redaction is no hot path, and the WASM
    /// stays smaller.
    #[cold]
    fn add(&mut self, op: &Op, s: &GraphicsState, rects: &[Rect]) -> Option<()> {
        let name = op.operator();
        let n = match name {
            b"h" | b"s" => {
                self.point(self.start, Point::End, s, rects);
                return Some(());
            }
            b"m" | b"l" => 2,
            b"c" => 6,
            _ => 4,
        };
        let args = op.operands();
        let (pairs, _) = args.get(args.len().checked_sub(n)?..)?.as_chunks();
        let mut pairs = pairs.iter();
        while let Some(p) = pairs.next() {
            let (x, y) = pair(p)?;
            if name == b"re" {
                // A move and four edges.
                let (w, h) = pair(pairs.next()?)?;
                let (r, t) = (x + w, y + h);
                let mut kind = Point::Move;
                for corner in [(x, y), (r, y), (r, t), (x, t), (x, y)] {
                    self.point(corner, kind, s, rects);
                    kind = Point::End;
                }
            } else {
                let kind = match name {
                    b"m" => Point::Move,
                    _ if pairs.len() > 0 => Point::Control,
                    _ => Point::End,
                };
                self.point((x, y), kind, s, rects);
            }
        }
        Some(())
    }

    /// Take in the next point of the path, given in user space.
    #[cold]
    fn point(&mut self, (x, y): (f64, f64), kind: Point, s: &GraphicsState, rects: &[Rect]) {
        let (px, py) = transform(&s.ctm, x, y);
        let to = Rect::new(px, py, px, py);
        let mut next = to;
        if kind == Point::Move {
            self.start = (x, y);
        } else {
            let Some(mut bounds) = self.pen else {
                self.unsure = true;
                return;
            };
            bounds.include(px, py);
            self.hit |= touches(rects, &bounds, reach(s));
            if kind == Point::Control {
                next = bounds;
            }
        }
        self.pen = Some(next);
    }
}

/// Two number operands.
fn pair([x, y]: &[Object; 2]) -> Option<(f64, f64)> {
    Some((number(x)?, number(y)?))
}

/// Remove the path-painting and shading operations that touch
/// `rects` (default user space) from `page`'s own content.
pub fn redact_line_art(
    doc: &mut Document,
    page: &Page,
    rects: &[Rect],
) -> Result<LineArtRedaction> {
    doc.in_operation(|doc| redact_line_art_within(doc, page, rects))
}

fn redact_line_art_within(
    doc: &mut Document,
    page: &Page,
    rects: &[Rect],
) -> Result<LineArtRedaction> {
    let mut t = Target::of_page(doc, page)?;
    let mut removed = Removed::new();
    let report = line_art_pass(doc, &mut t, rects, &mut removed)?;
    if report != LineArtRedaction::default() {
        // A removed shading's resource goes too (see `Target::drop_unused`).
        t.drop_unseen_patterns(doc, true);
        t.prune_resources(doc, removed.spans > 0, &mut removed.unread)?;
        let used = super::shared::used(doc, page.id)?;
        doc.set_page_ops(page.id, &t.ops)?;
        super::set_resources(doc, page.id, t.res)?;
        super::tags::finish(doc, page.id, &removed)?;
        super::shared::prune(doc, used, &mut removed.unread)?;
    }
    Ok(report)
}

/// The line-art pass over one stream's own operations, updating `t`.
#[cold]
pub(crate) fn line_art_pass(
    doc: &Document,
    t: &mut Target,
    rects: &[Rect],
    removed_content: &mut Removed,
) -> Result<LineArtRedaction> {
    let mut report = LineArtRedaction::default();
    if rects.is_empty() {
        return Ok(report);
    }
    let shadings = t.sub(doc, b"Shading");
    let mut removed: HashSet<usize> = HashSet::new();
    let mut path = Path::default();
    t.walk(doc, &mut |v| {
        // A segment or a path is compared with each rectangle (a `re`
        // with five points).
        if v.location.form.is_some() || doc.spend(work::times(rects.len(), 4)).is_err() {
            return;
        }
        let name = v.op.operator();
        // `s` closes the path before it strokes it.
        if is_construction(name) || name == b"s" {
            path.unsure |= path.add(v.op, v.state, rects).is_none();
            if name != b"s" {
                return;
            }
        }
        // How far the bounds tested below reach past themselves.
        let mut margin = (0.0, 0.0);
        let bounds = if is_paint(name) || name == b"n" {
            let done = std::mem::take(&mut path);
            // Only stroked: its segments decide, if all were followed.
            if matches!(name, b"S" | b"s") && !done.unsure {
                if done.hit {
                    removed.insert(v.location.index);
                }
                return;
            }
            let Some(b) = v.path.filter(|_| name != b"n") else {
                return;
            };
            if strokes(name) {
                margin = reach(v.state);
            }
            Some(b)
        } else if name == b"sh" {
            let bbox = match v.op.operands().first() {
                Some(Object::Name(n)) => shadings
                    .as_ref()
                    .and_then(|s| s.get(n.as_bytes()))
                    .and_then(|o| doc.resolve(o).ok())
                    .and_then(|o| match o {
                        Object::Dict(d) => Some(d),
                        Object::Stream(s) => Some(&s.dict),
                        _ => None,
                    })
                    .and_then(|d| Rect::from_array(d.get(b"BBox")))
                    .map(|b| b.transform(&v.state.ctm)),
                _ => None,
            };
            match (v.state.clip, bbox) {
                (Some(c), Some(b)) => c.intersect(&b),
                (Some(c), None) => Some(c),
                (None, Some(b)) => Some(b),
                // Unbounded: covers every rect.
                (None, None) => rects.first().copied(),
            }
        } else {
            // Inside a path, these leave the segments tested so far with
            // a matrix or width it may not be painted with.
            path.unsure |= path.pen.is_some() && matches!(name, b"w" | b"cm" | b"gs" | b"q" | b"Q");
            return;
        };
        if bounds.is_some_and(|b| touches(rects, &b, margin)) {
            removed.insert(v.location.index);
        }
    })?;
    if removed.is_empty() {
        return Ok(report);
    }
    removed_content.hit(doc, t, &|i| removed.contains(&i));

    let ops = std::mem::take(&mut t.ops);
    let mut out: Vec<Option<Op>> = Vec::with_capacity(ops.len());
    // Positions in `out` of the current path's construction, and whether
    // it sets a clip.
    let mut path: Vec<usize> = Vec::new();
    let mut clip = false;
    for (index, op) in ops.into_iter().enumerate() {
        let name = op.operator();
        if is_construction(name) {
            path.push(out.len());
            out.push(Some(op));
            continue;
        }
        if matches!(name, b"W" | b"W*") {
            clip = true;
            out.push(Some(op));
            continue;
        }
        let (ends_path, shading) = (is_paint(name) || name == b"n", name == b"sh");
        if removed.contains(&index) {
            if shading {
                report.shadings = report.shadings.saturating_add(1);
            } else {
                report.paths = report.paths.saturating_add(1);
                if clip {
                    out.push(Some(Op::new(b"n", vec![])));
                } else {
                    for &at in &path {
                        if let Some(slot) = out.get_mut(at) {
                            *slot = None;
                        }
                    }
                }
            }
        } else {
            out.push(Some(op));
        }
        if ends_path {
            path.clear();
            clip = false;
        }
    }
    t.ops = out.into_iter().flatten().collect();
    Ok(report)
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::content::write;
    use crate::document::OpenOptions;

    fn pdf(body: &str, res: &str) -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
                 /Resources << {res} >> >>"
            ),
            format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        out
    }

    /// Redact `rect`; returns the report and the rewritten content.
    fn run(body: &str, res: &str, rect: Rect) -> (LineArtRedaction, String) {
        let mut doc = Document::open(pdf(body, res), OpenOptions::default()).unwrap();
        let page = doc.pages().unwrap()[0].clone();
        let r = redact_line_art(&mut doc, &page, &[rect]).unwrap();
        let page = doc.pages().unwrap()[0].clone();
        let ops = doc.page_ops(&page).unwrap();
        (r, String::from_utf8(write(&ops)).unwrap())
    }

    #[test]
    fn removes_touching_paths_with_their_construction() {
        let body = "0 0 1 rg 10 10 30 30 re f 150 150 20 20 re f 1 0 0 RG 0 100 m 200 100 l S";
        let (r, c) = run(body, "", Rect::new(35.0, 35.0, 60.0, 60.0));
        assert_eq!(
            r,
            LineArtRedaction {
                paths: 1,
                shadings: 0
            }
        );
        assert!(!c.contains("10 10 30 30 re"), "{c}");
        assert!(
            c.contains("150 150 20 20 re\nf") && c.contains("200 100 l\nS"),
            "{c}"
        );
    }

    #[test]
    fn stroke_width_counts_under_the_matrix() {
        // Device y = 110; 0.4 user units wide at scale 10 reaches 107.2.
        let body = "q 10 0 0 10 0 0 cm 0.4 w 0 11 m 10 11 l S Q";
        let (r, _) = run(body, "", Rect::new(0.0, 0.0, 200.0, 108.0));
        assert_eq!(r.paths, 1);
        // Filled, the same path keeps clear of the rect.
        let body = "q 10 0 0 10 0 0 cm 0.4 w 0 11 m 10 11 l f Q";
        let (r, _) = run(body, "", Rect::new(0.0, 0.0, 200.0, 108.0));
        assert_eq!(r.paths, 0);
    }

    #[test]
    fn clipping_paths_become_n() {
        let body = "q 0 0 50 50 re W f 0 0 200 200 re f Q 120 120 10 10 re f";
        let (r, c) = run(body, "", Rect::new(10.0, 10.0, 20.0, 20.0));
        assert_eq!(r.paths, 2);
        assert!(c.contains("0 0 50 50 re\nW\nn"), "{c}");
        assert!(
            !c.contains("0 0 200 200 re") && c.contains("120 120 10 10 re\nf"),
            "{c}"
        );
    }

    #[test]
    fn curves_count_control_points() {
        // The curve's control points bulge up to y = 150.
        let body = "0 100 m 50 150 150 150 200 100 c S";
        let (r, _) = run(body, "", Rect::new(90.0, 140.0, 110.0, 145.0));
        assert_eq!(r.paths, 1);
    }

    /// Paths removed by `rect` from a page running `body`.
    fn paths(body: &str, rect: (f64, f64, f64, f64)) -> usize {
        run(body, "", Rect::new(rect.0, rect.1, rect.2, rect.3))
            .0
            .paths
    }

    #[test]
    fn a_stroked_frame_around_the_rect_stays() {
        let body = "1 0 0 RG 4 w 10 10 180 180 re S";
        let (r, c) = run(body, "", Rect::new(50.0, 100.0, 100.0, 120.0));
        assert_eq!(r, LineArtRedaction::default());
        assert!(c.contains("10 10 180 180 re\nS"), "{c}");
        // Crossing a side, the whole frame goes.
        let (r, c) = run(body, "", Rect::new(0.0, 90.0, 30.0, 110.0));
        assert_eq!(r.paths, 1);
        assert!(!c.contains("re") && !c.contains("\nS"), "{c}");
        for side in [
            (180.0, 90.0, 195.0, 110.0),
            (90.0, 0.0, 110.0, 20.0),
            (90.0, 180.0, 110.0, 199.0),
        ] {
            assert_eq!(paths(body, side), 1, "{side:?}");
        }
    }

    #[test]
    fn stroke_margin_of_a_segment() {
        let body = "10 w 20 100 m 180 100 l S";
        let hw = 5.0 * std::f64::consts::SQRT_2;
        assert_eq!(paths(body, (50.0, 100.0 + hw, 60.0, 150.0)), 1);
        assert_eq!(paths(body, (50.0, 107.1, 60.0, 150.0)), 0);
        assert_eq!(paths(body, (50.0, 50.0, 60.0, 93.0)), 1);
        assert_eq!(paths(body, (50.0, 50.0, 60.0, 92.9)), 0);
        // Past the end, as a square cap reaches.
        assert_eq!(paths(body, (187.0, 90.0, 199.0, 110.0)), 1);
        assert_eq!(paths(body, (187.1, 90.0, 199.0, 110.0)), 0);
    }

    #[test]
    fn a_polyline_is_tested_segment_by_segment() {
        let body = "20 20 m 180 20 l 180 180 l S";
        assert_eq!(paths(body, (30.0, 100.0, 60.0, 140.0)), 0);
        assert_eq!(paths(body, (170.0, 100.0, 190.0, 140.0)), 1);
        // A segment counts by its bounds: the empty corner of a diagonal.
        let body = "20 20 m 180 180 l S";
        assert_eq!(paths(body, (30.0, 150.0, 50.0, 170.0)), 1);
    }

    #[test]
    fn each_curve_is_tested_by_its_control_points() {
        let rect_in_the_middle = (80.0, 80.0, 120.0, 120.0);
        let body = "20 20 m 10 60 10 140 20 180 c 60 195 140 195 180 180 c S";
        assert_eq!(paths(body, rect_in_the_middle), 0);
        assert_eq!(paths(body, (10.0, 90.0, 12.0, 110.0)), 1);
        assert_eq!(paths(body, (90.0, 192.0, 110.0, 196.0)), 1);
        let body = "20 20 m 10 100 20 180 v 100 195 180 180 y S";
        assert_eq!(paths(body, rect_in_the_middle), 0);
        assert_eq!(paths(body, (10.0, 90.0, 12.0, 110.0)), 1);
        assert_eq!(paths(body, (90.0, 192.0, 110.0, 196.0)), 1);
    }

    #[test]
    fn closing_segments() {
        // Three sides, the bottom one open.
        let body = "20 20 m 20 180 l 180 180 l 180 20 l";
        let bottom = (90.0, 10.0, 110.0, 25.0);
        assert_eq!(paths(&format!("{body} h S"), bottom), 1);
        assert_eq!(paths(&format!("{body} s"), bottom), 1);
        assert_eq!(paths(&format!("{body} S"), bottom), 0);
        // `l` after `h` starts at the subpath's start.
        let body = "20 20 m 20 180 l h 180 20 l S";
        assert_eq!(paths(body, bottom), 1);
        // A point alone paints nothing; closed, round caps may paint a dot.
        let at = (90.0, 90.0, 110.0, 110.0);
        assert_eq!(paths("100 100 m S", at), 0);
        assert_eq!(paths("100 100 m h S", at), 1);
        assert_eq!(paths("100 100 m s", at), 1);
    }

    #[test]
    fn segments_under_the_matrix() {
        // A square turned by 10 degrees about (100, 100): its corners are
        // about (41, 59), (141, 41), (159, 141) and (59, 159).
        let turned = "q 0.9848 0.1736 -0.1736 0.9848 100 100 cm -50 -50 100 100 re S Q";
        let scaled = "q 1 0 0 1 100 100 cm 0.9848 0.1736 -0.1736 0.9848 0 0 cm \
                      2 0 0 2 0 0 cm -25 -25 50 50 re S Q";
        for body in [turned, scaled] {
            assert_eq!(paths(body, (90.0, 90.0, 110.0, 110.0)), 0, "{body}");
            for edge in [
                (88.0, 45.0, 92.0, 55.0),
                (148.0, 88.0, 152.0, 92.0),
                (108.0, 148.0, 112.0, 152.0),
                (48.0, 108.0, 52.0, 112.0),
            ] {
                assert_eq!(paths(body, edge), 1, "{body} {edge:?}");
            }
        }
        // At 45 degrees the boxes of the four edges meet at the centre.
        let body = "q 0.7071 0.7071 -0.7071 0.7071 100 100 cm -50 -50 100 100 re S Q";
        assert_eq!(paths(body, (90.0, 90.0, 110.0, 110.0)), 1);
        // The margin follows the scale of each axis.
        let body = "q 10 0 0 1 0 0 cm 2 w 2 100 m 18 100 l S Q";
        assert_eq!(paths(body, (0.0, 100.0, 6.0, 110.0)), 1);
        assert_eq!(paths(body, (0.0, 100.0, 5.8, 110.0)), 0);
        assert_eq!(paths(body, (50.0, 101.4, 60.0, 110.0)), 1);
        assert_eq!(paths(body, (50.0, 101.5, 60.0, 110.0)), 0);
    }

    #[test]
    fn a_stroked_clip_path_stays_where_no_segment_touches() {
        let body = "10 10 180 180 re W S";
        let (r, c) = run(body, "", Rect::new(90.0, 90.0, 110.0, 110.0));
        assert_eq!(r.paths, 0);
        assert!(c.contains("10 10 180 180 re\nW\nS"), "{c}");
        let (r, c) = run(body, "", Rect::new(0.0, 90.0, 30.0, 110.0));
        assert_eq!(r.paths, 1);
        assert!(c.contains("10 10 180 180 re\nW\nn"), "{c}");
    }

    #[test]
    fn one_touched_segment_removes_the_whole_path() {
        let body = "20 20 m 60 20 l 20 180 m 60 180 l S";
        assert_eq!(paths(body, (30.0, 90.0, 50.0, 110.0)), 0);
        let (r, c) = run(body, "", Rect::new(30.0, 10.0, 50.0, 30.0));
        assert_eq!(r.paths, 1);
        assert!(!c.contains(" m") && !c.contains(" l"), "{c}");
    }

    #[test]
    fn an_unsure_path_is_tested_by_its_whole_bounds() {
        let corner = "20 20 m 180 20 l 180 180 l";
        let inside = (30.0, 100.0, 50.0, 140.0);
        for body in [
            format!("100 100 l {corner} S"),
            format!("h {corner} S"),
            format!("100 100 110 110 v {corner} S"),
            format!("{corner} /x 5 l S"),
            format!("{corner} 5 l s"),
            format!("{corner} 1 2 3 re S"),
            format!("(a) 5 m {corner} S"),
        ] {
            assert_eq!(paths(&body, inside), 1, "{body}");
        }
        // Extra leading operands are tolerated, as elsewhere.
        assert_eq!(paths("7 20 20 m 9 180 20 l 180 180 l S", inside), 0);
    }

    #[test]
    fn a_state_change_inside_a_path_makes_it_unsure() {
        let inside = (30.0, 100.0, 50.0, 140.0);
        let path = |op: &str| format!("20 20 m 180 20 l {op} 180 180 l S");
        for op in ["2 w", "1 0 0 1 0 0 cm", "/G gs", "q", "Q"] {
            assert_eq!(paths(&path(op), inside), 1, "{op}");
        }
        // A colour changes nothing about the segments.
        assert_eq!(paths(&path("1 0 0 RG 0 g"), inside), 0);
    }

    #[test]
    fn filled_paths_still_count_their_whole_bounds() {
        for op in ["f", "F", "f*", "B", "B*", "b", "b*"] {
            let body = format!("10 10 180 180 re {op}");
            assert_eq!(paths(&body, (90.0, 90.0, 110.0, 110.0)), 1, "{op}");
        }
    }

    #[test]
    fn each_path_starts_fresh() {
        let line = "20 100 m 180 100 l";
        let corner = "20 20 m 20 180 l 180 180 l S";
        let on_line = (90.0, 95.0, 110.0, 105.0);
        assert_eq!(paths(&format!("{line} n {corner}"), on_line), 0);
        assert_eq!(paths(&format!("{line} S {corner}"), on_line), 1);
        assert_eq!(paths(&format!("{line} f {corner}"), on_line), 1);
        // An unsure path does not make the next one unsure.
        let body = format!("5 5 l S {corner}");
        assert_eq!(paths(&body, (90.0, 95.0, 110.0, 105.0)), 0);
    }

    #[test]
    fn dashes_and_zero_width() {
        // In a gap of the dash pattern: dashes are not looked at.
        let body = "[3 3] 0 d 20 100 m 180 100 l S";
        assert_eq!(paths(body, (24.0, 99.0, 25.0, 101.0)), 1);
        let body = "0 w 20 100 m 180 100 l S";
        assert_eq!(paths(body, (50.0, 100.0, 60.0, 110.0)), 1);
        assert_eq!(paths(body, (50.0, 100.1, 60.0, 110.0)), 0);
    }

    #[test]
    fn shadings() {
        let res = "/Shading << /Sh1 << /ShadingType 2 /ColorSpace /DeviceGray \
                   /Coords [0 0 1 0] /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >> \
                   /Sh2 << /ShadingType 2 /ColorSpace /DeviceGray /BBox [150 150 200 200] \
                   /Coords [0 0 1 0] /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >> >>";
        // Unclipped, clipped away, clipped onto the rect, and bounded by /BBox.
        let body = "/Sh1 sh q 150 150 50 50 re W n /Sh1 sh Q q 0 0 20 20 re W n /Sh1 sh Q /Sh2 sh";
        let (r, c) = run(body, res, Rect::new(5.0, 5.0, 10.0, 10.0));
        assert_eq!(r.shadings, 2);
        assert_eq!(c.matches("sh").count(), 2, "{c}");
        assert!(
            c.contains("150 150 50 50 re\nW\nn\n/Sh1 sh") && c.contains("/Sh2 sh"),
            "{c}"
        );
    }

    #[test]
    fn nothing_touched_leaves_the_page() {
        let mut doc = Document::open(pdf("10 10 5 5 re f", ""), OpenOptions::default()).unwrap();
        let page = doc.pages().unwrap()[0].clone();
        let r = redact_line_art(&mut doc, &page, &[Rect::new(100.0, 100.0, 110.0, 110.0)]).unwrap();
        assert_eq!(r, LineArtRedaction::default());
        assert!(
            matches!(doc.pages().unwrap()[0].dict.get(b"Contents"), Some(Object::Ref(id)) if id.num == 4)
        );
    }
}
