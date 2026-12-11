//! Drawing for the annotation types added by D186: line endings (ISO
//! 32000 §12.5.6.7), cloudy borders (§12.5.4), standard stamps (§12.5.6.12),
//! carets (§12.5.6.11) and file attachment icons (§12.5.6.15). Everything
//! here writes content stream text in page coordinates, as
//! [`crate::annots`] does.

use crate::annots::{LineEnd, Point};
use crate::fill::{fmt, glyph_width, lit};

/// The standard stamp names: `/Name`, the words drawn, and the default
/// colour (red, green or blue, as such stamps are conventionally coloured).
pub(crate) const STAMPS: [(&str, &str, [f64; 3]); 14] = [
    ("Approved", "APPROVED", GREEN),
    ("Experimental", "EXPERIMENTAL", BLUE),
    ("NotApproved", "NOT APPROVED", RED),
    ("AsIs", "AS IS", BLUE),
    ("Expired", "EXPIRED", RED),
    ("NotForPublicRelease", "NOT FOR PUBLIC RELEASE", RED),
    ("Confidential", "CONFIDENTIAL", RED),
    ("Final", "FINAL", GREEN),
    ("Sold", "SOLD", BLUE),
    ("Departmental", "DEPARTMENTAL", BLUE),
    ("ForComment", "FOR COMMENT", BLUE),
    ("TopSecret", "TOP SECRET", RED),
    ("Draft", "DRAFT", RED),
    ("ForPublicRelease", "FOR PUBLIC RELEASE", GREEN),
];
const RED: [f64; 3] = [0.75, 0.0, 0.0];
const GREEN: [f64; 3] = [0.0, 0.5, 0.1];
const BLUE: [f64; 3] = [0.0, 0.2, 0.75];

/// The file attachment icon names (§12.5.6.15).
pub(crate) const ICONS: [&str; 4] = ["PushPin", "GraphPushPin", "Paperclip", "Tag"];

fn rgb(c: [f64; 3]) -> String {
    format!("{} {} {}", fmt(c[0]), fmt(c[1]), fmt(c[2]))
}

fn add(p: Point, u: Point, k: f64) -> Point {
    (p.0 + u.0 * k, p.1 + u.1 * k)
}

/// The size of a line ending for a border `w` points wide.
pub(crate) fn end_size(w: f64) -> f64 {
    (w * 4.0).max(8.0)
}

/// The shape of each line ending, in units of its size with the endpoint at
/// the origin and the outward direction along +x, in the order of
/// [`LineEnd`] (`None` has none): path, and whether it is closed.
const END_SHAPES: [(&str, bool); 10] = [
    ("", false),
    ("-.5 -.5 1 1 re", true),
    (
        ".5 0 m .5 .2761 .2761 .5 0 .5 c -.2761 .5 -.5 .2761 -.5 0 c -.5 -.2761 -.2761 -.5 0 -.5 c .2761 -.5 .5 -.2761 .5 0 c h",
        true,
    ),
    (".5 0 m 0 .5 l -.5 0 l 0 -.5 l h", true),
    ("-1 .4 m 0 0 l -1 -.4 l", false),
    ("-1 .4 m 0 0 l -1 -.4 l h", true),
    ("0 -.5 m 0 .5 l", false),
    ("0 .4 m -1 0 l 0 -.4 l", false),
    ("0 .4 m -1 0 l 0 -.4 l h", true),
    ("-.25 -.433 m .25 .433 l", false),
];

/// Draw the ending styles `ends` at the first and last of `pts`, size `s`,
/// pointing away from the line. Closed shapes are filled with `fill` when
/// it is given; the stroke colour and width `w` are already set.
pub(crate) fn line_ends(
    out: &mut String,
    pts: &[Point],
    ends: [LineEnd; 2],
    s: f64,
    w: f64,
    fill: Option<[f64; 3]>,
) {
    let (Some(first), Some(second), Some(last)) = (
        pts.first().copied(),
        pts.get(1).copied(),
        pts.last().copied(),
    ) else {
        return;
    };
    let before_last = pts
        .len()
        .checked_sub(2)
        .and_then(|i| pts.get(i))
        .copied()
        .unwrap_or(second);
    for (style, (p, q)) in ends.into_iter().zip([(first, second), (last, before_last)]) {
        let (dx, dy) = (p.0 - q.0, p.1 - q.1);
        let len = dx.hypot(dy);
        let Some((path, closed)) = END_SHAPES.get(style as usize).filter(|_| len >= 1e-9) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let (ux, uy) = (dx / len * s, dy / len * s);
        out.push_str(&format!(
            "q {} {} {} {} {} {} cm {} w\n",
            fmt(ux),
            fmt(uy),
            fmt(-uy),
            fmt(ux),
            fmt(p.0),
            fmt(p.1),
            fmt(w / s)
        ));
        let paint = match (closed, fill) {
            (true, Some(f)) => {
                out.push_str(&format!("{} rg\n", rgb(f)));
                "B"
            }
            _ => "S",
        };
        out.push_str(path);
        out.push(' ');
        out.push_str(paint);
        out.push_str("\nQ\n");
    }
}

/// A closed cloudy outline: `pts` (a simple polygon) with a semicircular
/// scallop, at most `d` long, bulging outward along every edge.
pub(crate) fn cloud(out: &mut String, pts: &[Point], d: f64) {
    let n = pts.len();
    let area2: f64 = pts
        .iter()
        .zip(pts.iter().cycle().skip(1))
        .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
        .sum();
    let perimeter: f64 = pts
        .iter()
        .zip(pts.iter().cycle().skip(1))
        .map(|(a, b)| (b.0 - a.0).hypot(b.1 - a.1))
        .sum();
    // At most about 10,000 scallops, whatever the size.
    let d = d.max(perimeter / 10_000.0).max(1e-3);
    let mut started = false;
    for (a, b) in pts.iter().zip(pts.iter().cycle().skip(1)).take(n) {
        let len = (b.0 - a.0).hypot(b.1 - a.1);
        if len < 1e-9 {
            continue;
        }
        let steps = (len / d).ceil().max(1.0) as usize;
        let dir = ((b.0 - a.0) / len, (b.1 - a.1) / len);
        // Outward is to the right of travel for a counter-clockwise outline.
        let outward = if area2 >= 0.0 {
            (dir.1, -dir.0)
        } else {
            (-dir.1, dir.0)
        };
        let seg = len / steps as f64;
        let k = seg / 2.0 * 4.0 / 3.0;
        for i in 0..steps {
            let p = add(*a, dir, seg * i as f64);
            let q = add(*a, dir, seg * (i as f64 + 1.0));
            if !started {
                out.push_str(&format!("{} {} m\n", fmt(p.0), fmt(p.1)));
                started = true;
            }
            let (c1, c2) = (add(p, outward, k), add(q, outward, k));
            out.push_str(&format!(
                "{} {} {} {} {} {} c\n",
                fmt(c1.0),
                fmt(c1.1),
                fmt(c2.0),
                fmt(c2.1),
                fmt(q.0),
                fmt(q.1)
            ));
        }
    }
    out.push_str("h\n");
}

/// Vertices of the ellipse inscribed in `r`, counter-clockwise, at most
/// `d` apart.
pub(crate) fn ellipse_points(r: [f64; 4], d: f64) -> Vec<Point> {
    let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    let (rx, ry) = ((r[2] - r[0]) / 2.0, (r[3] - r[1]) / 2.0);
    let per = std::f64::consts::TAU * ((rx * rx + ry * ry) / 2.0).sqrt();
    // The ellipse is longer than its chords: leave a margin.
    let n = ((per / d.max(per / 4_000.0)).ceil() * 1.2).clamp(8.0, 5_000.0) as usize;
    (0..n)
        .map(|i| {
            let t = std::f64::consts::TAU * i as f64 / n as f64;
            (cx + rx * t.cos(), cy + ry * t.sin())
        })
        .collect()
}

/// A standard stamp's content: a border, and the label in Helvetica-Bold
/// (resource `/Helv`) as large as fits, centred.
pub(crate) fn stamp(
    r: [f64; 4],
    label: &str,
    color: [f64; 3],
    w: f64,
    fill: Option<[f64; 3]>,
) -> String {
    let mut o = String::new();
    let (bw, bh) = (r[2] - r[0], r[3] - r[1]);
    if let Some(f) = fill {
        o.push_str(&format!(
            "{} rg {} {} {} {} re f\n",
            rgb(f),
            fmt(r[0]),
            fmt(r[1]),
            fmt(bw),
            fmt(bh)
        ));
    }
    if w > 0.0 {
        let i = w / 2.0;
        o.push_str(&format!(
            "{} RG {} w 1 j\n{} {} {} {} re S\n",
            rgb(color),
            fmt(w),
            fmt(r[0] + i),
            fmt(r[1] + i),
            fmt((bw - w).max(0.0)),
            fmt((bh - w).max(0.0))
        ));
    }
    let pad = w + 2.0;
    let (iw, ih) = (bw - 2.0 * pad, bh - 2.0 * pad);
    let bytes = label.as_bytes();
    // Helvetica's widths, a little wider for Bold.
    let unit = bytes.iter().map(|c| glyph_width(*c, false)).sum::<f64>() * 1.03 / 1000.0;
    let size = (iw / unit.max(1e-6)).min(ih * 0.6).min(500.0);
    if size >= 1.0 {
        o.push_str(&format!(
            "BT /Helv {} Tf {} rg 1 0 0 1 {} {} Tm ({}) Tj ET\n",
            fmt(size),
            rgb(color),
            fmt((r[0] + r[2]) / 2.0 - unit * size / 2.0),
            fmt((r[1] + r[3]) / 2.0 - 0.718 * size / 2.0),
            lit(bytes)
        ));
    }
    o
}

/// A caret in `r`: a filled mark like `^` with a hollow underside.
pub(crate) fn caret(r: [f64; 4]) -> String {
    format!(
        "q {} 0 0 {} {} {} cm\n0 0 m .4 0 .38 .55 .5 1 c .62 .55 .6 0 1 0 c .65 .1 .7 .3 .5 .3 c .3 .3 .35 .1 0 0 c f\nQ\n",
        fmt(r[2] - r[0]),
        fmt(r[3] - r[1]),
        fmt(r[0]),
        fmt(r[1])
    )
}

/// The icon `name` (one of [`ICONS`]) in the 20 × 20 square at `(x, y)`,
/// filled with `color` and outlined in black.
pub(crate) fn icon(name: &str, x: f64, y: f64, color: [f64; 3]) -> String {
    let shape = match name {
        "Paperclip" => "14 5 m 14 15 l 14 19 8 19 8 15 c 8 5 l 8 1 11 1 11 5 c 11 12 l S",
        "GraphPushPin" => {
            "3 3 3 4 re B 8.5 3 3 6 re B 14 3 3 8 re B 2 2 m 18 2 l S \
             13 16 m 13 19 7 19 7 16 c 7 13 13 13 13 16 c B"
        }
        "Tag" => "2 3 m 13 3 l 18 10 l 13 17 l 2 17 l h 8 10 m 8 11 4 11 4 10 c 4 9 8 9 8 10 c B*",
        _ => "15 14 m 15 19 5 19 5 14 c 5 9 15 9 15 14 c B 10 9 m 10 1 l S",
    };
    format!(
        "q 1 0 0 1 {} {} cm {} rg 0 G 1 w 1 J 1 j\n{shape}\nQ\n",
        fmt(x),
        fmt(y),
        rgb(color)
    )
}
