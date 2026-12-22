//! Remove line art touching a redaction rect (#97).
//!
//! A path-painting operation (fill, stroke or both) is removed when the
//! bounds of its path touch a rect, and so is the path that built it. The
//! bounds take in Bézier control points, and for stroking ops half the
//! line width (scaled by the matrix, times √2 for caps and joins), so
//! they err on the side of removing. A path that also sets a clip keeps
//! its construction and `W`, painted with `n` instead, so later content
//! stays clipped as before. A shading painted with `sh` covers the clip
//! region, narrowed by its `/BBox`; with neither it covers the page, and
//! is removed.
//!
//! Only the page's own content is changed; form XObjects come with #98.

use std::collections::HashSet;

use super::{Removed, Target};
use crate::content::{Matrix, Op, Rect};
use crate::document::Document;
use crate::error::Result;
use crate::object::Object;
use crate::pagetree::Page;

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

/// Grow `r` by a user-space distance `d` mapped through `m`.
fn grow(r: Rect, m: &Matrix, d: f64) -> Rect {
    let [a, b, c, dd, ..] = *m;
    let ex = d * (a.abs() + c.abs());
    let ey = d * (b.abs() + dd.abs());
    Rect::new(r.x0 - ex, r.y0 - ey, r.x1 + ex, r.y1 + ey)
}

/// Remove the path-painting and shading operations whose bounds touch
/// `rects` (default user space) from `page`'s own content.
pub fn redact_line_art(
    doc: &mut Document,
    page: &Page,
    rects: &[Rect],
) -> Result<LineArtRedaction> {
    let mut t = Target::of_page(doc, page)?;
    let mut removed = Removed::new();
    let report = line_art_pass(doc, &mut t, rects, &mut removed);
    if report != LineArtRedaction::default() {
        // A removed shading's resource goes too (see `Target::drop_unused`).
        t.drop_unseen_patterns(doc, true);
        t.prune_resources(doc, removed.spans > 0, &mut removed.unread);
        let used = super::shared::used(doc, page.id)?;
        doc.set_page_ops(page.id, &t.ops)?;
        super::set_resources(doc, page.id, t.res)?;
        super::tags::finish(doc, page.id, &removed)?;
        super::shared::prune(doc, used, &mut removed.unread)?;
    }
    Ok(report)
}

/// The line-art pass over one stream's own operations, updating `t`.
pub(crate) fn line_art_pass(
    doc: &Document,
    t: &mut Target,
    rects: &[Rect],
    removed_content: &mut Removed,
) -> LineArtRedaction {
    let mut report = LineArtRedaction::default();
    if rects.is_empty() {
        return report;
    }
    let shadings = t.sub(doc, b"Shading");
    let touches = |b: &Rect| rects.iter().any(|r| b.intersect(r).is_some());
    let mut removed: HashSet<usize> = HashSet::new();
    t.walk(doc, &mut |v| {
        if v.location.form.is_some() {
            return;
        }
        let name = v.op.operator();
        let bounds = if is_paint(name) {
            let Some(mut b) = v.path else { return };
            if strokes(name) {
                let hw = v.state.line_width.max(0.0) / 2.0 * std::f64::consts::SQRT_2;
                b = grow(b, &v.state.ctm, hw);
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
                (None, None) => Some(
                    rects
                        .first()
                        .copied()
                        .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0)),
                ),
            }
        } else {
            return;
        };
        if bounds.is_some_and(|b| touches(&b)) {
            removed.insert(v.location.index);
        }
    });
    if removed.is_empty() {
        return report;
    }
    removed_content.hit(doc, t, &|i| removed.contains(&i));

    let ops = std::mem::take(&mut t.ops);
    let mut out: Vec<Option<Op>> = Vec::with_capacity(ops.len());
    // Positions in `out` of the current path's construction, and whether
    // it sets a clip.
    let mut path: Vec<usize> = Vec::new();
    let mut clip = false;
    for (index, op) in ops.into_iter().enumerate() {
        let name = op.operator().to_vec();
        if is_construction(&name) {
            path.push(out.len());
            out.push(Some(op));
            continue;
        }
        if matches!(name.as_slice(), b"W" | b"W*") {
            clip = true;
            out.push(Some(op));
            continue;
        }
        let ends_path = is_paint(&name) || name == b"n";
        if removed.contains(&index) {
            if name == b"sh" {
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
    report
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
