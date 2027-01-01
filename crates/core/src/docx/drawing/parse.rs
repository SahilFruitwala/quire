//! The small grammar of the SVG Quire writes: attributes, matrices,
//! colours, path data and base64.

use crate::content::Matrix;
use crate::render::lines::{Bounds, Sub};

/// Decode padded base64 (RFC 4648); anything else ends it.
pub(super) fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((text.len() / 4).saturating_mul(3));
    let (mut bits, mut count) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c.wrapping_sub(b'A'),
            b'a'..=b'z' => c.wrapping_sub(b'a').wrapping_add(26),
            b'0'..=b'9' => c.wrapping_sub(b'0').wrapping_add(52),
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        bits = (bits << 6) | u32::from(v);
        count = count.wrapping_add(6);
        if count >= 8 {
            count = count.wrapping_sub(8);
            out.push(u8::try_from((bits >> count) & 0xff).ok()?);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The value of `name` in a tag.
/// Whether a PNG, as base64, has no see-through parts: plain grey or
/// colour, by the colour type in its header.
pub(super) fn opaque(data: &str) -> bool {
    let head = data.get(..36).and_then(base64);
    matches!(head.as_deref().and_then(|h| h.get(25)), Some(0 | 2))
}

pub(super) fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    loop {
        let at = rest.find(name)?;
        let before = rest.get(..at)?;
        let after = rest.get(at.checked_add(name.len())?..)?;
        if before.ends_with(' ')
            && let Some(value) = after.strip_prefix("=\"")
        {
            return value.get(..value.find('"')?);
        }
        rest = after;
    }
}

pub(super) fn number(s: &str) -> Option<f64> {
    s.parse().ok().filter(|v: &f64| v.is_finite())
}

pub(super) fn attr_number(tag: &str, name: &str) -> Option<f64> {
    attr(tag, name).and_then(number)
}

/// `matrix(a b c d e f)`.
pub(super) fn matrix(tag: &str) -> Option<Matrix> {
    let inner = attr(tag, "transform")?
        .strip_prefix("matrix(")?
        .strip_suffix(')')?;
    let mut values = inner.split(' ').map(number);
    let mut m = [0.0; 6];
    for v in &mut m {
        *v = values.next()??;
    }
    Some(m)
}

/// `#rrggbb` as `0xRRGGBB`.
pub(super) fn colour(s: &str) -> Option<u32> {
    u32::from_str_radix(s.strip_prefix('#')?.get(..6)?, 16).ok()
}

/// Whether paint of a colour shows on white paper, as `render/lines.rs`
/// judges it: not every channel `fa` or more.
pub(in crate::docx) fn inked(colour: u32) -> bool {
    colour.to_be_bytes().iter().skip(1).any(|&v| v < 0xfa)
}

/// The id in `url(#c12)`, `#g3` or `i4`, after its letter.
pub(super) fn id(s: &str, letter: char) -> Option<u32> {
    let s = s.strip_prefix("url(").unwrap_or(s);
    let s = s.strip_prefix('#').unwrap_or(s);
    let s = s.strip_suffix(')').unwrap_or(s);
    s.strip_prefix(letter)?.parse().ok()
}

/// Call `emit` with each subpath of path data made of M, L, C and Z.
pub(super) fn subpaths(d: &str, sub: &mut Sub, mut emit: impl FnMut(&mut Sub)) {
    let mut open = false;
    let mut start = (0.0, 0.0);
    let mut rest = d;
    while let Some(command) = rest.chars().next() {
        rest = rest.get(command.len_utf8()..).unwrap_or_default();
        if command == 'Z' {
            if open {
                sub.closed = true;
                emit(sub);
                open = false;
            }
            continue;
        }
        let count = match command {
            'M' | 'L' => 2,
            'C' => 6,
            _ => break,
        };
        let mut values = [0.0; 6];
        for v in values.iter_mut().take(count) {
            rest = rest.trim_start_matches(' ');
            let end = rest
                .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e')))
                .unwrap_or(rest.len());
            let Some(n) = rest.get(..end).and_then(number) else {
                return;
            };
            *v = n;
            rest = rest.get(end..).unwrap_or_default();
        }
        let end = match count {
            2 => (values[0], values[1]),
            _ => (values[4], values[5]),
        };
        if command == 'M' {
            if open {
                emit(sub);
            }
            start = end;
            sub.begin(start);
            open = true;
            continue;
        }
        if !open {
            sub.begin(start);
            open = true;
        }
        sub.points.push(end);
        sub.straight.push(command == 'L');
        sub.curved |= command == 'C';
    }
    if open {
        emit(sub);
    }
}

/// Whether the points fill their box but for rounded corners, as the panel
/// behind a callout does.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn rounded(points: &[(f64, f64)], [x0, y0, x1, y1]: Bounds) -> bool {
    let (w, h) = (x1 - x0, y1 - y0);
    if w < 60.0 || h < 20.0 || points.len() > 200 {
        return false;
    }
    let turns = points.iter().zip(points.iter().cycle().skip(1));
    let twice: f64 = turns.map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
    twice.abs() / 2.0 >= 0.95 * w * h
}

/// Whether the points go round an axis-aligned rectangle.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn rectangle(points: &[(f64, f64)]) -> bool {
    let same =
        |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= 0.01 && (a.1 - b.1).abs() <= 0.01;
    let mut corners: Vec<(f64, f64)> = Vec::with_capacity(6);
    for &p in points {
        if corners.last().is_none_or(|&l| !same(l, p)) {
            if corners.len() > 5 {
                return false;
            }
            corners.push(p);
        }
    }
    if corners.len() == 5
        && corners
            .first()
            .zip(corners.last())
            .is_some_and(|(a, b)| same(*a, *b))
    {
        corners.pop();
    }
    corners.len() == 4
        && corners
            .iter()
            .zip(corners.iter().cycle().skip(1))
            .all(|(a, b)| (a.0 - b.0).abs() <= 0.6 || (a.1 - b.1).abs() <= 0.6)
}

/// The box cut to `clip`, if anything is left (a line has no area but
/// stays).
pub(super) fn cut(b: Bounds, clip: Bounds) -> Option<Bounds> {
    let out = [
        b[0].max(clip[0]),
        b[1].max(clip[1]),
        b[2].min(clip[2]),
        b[3].min(clip[3]),
    ];
    (out[0] <= out[2] && out[1] <= out[3]).then_some(out)
}
