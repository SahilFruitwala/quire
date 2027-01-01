//! A page's characters and lines, with what is hidden taken out (step 1) and
//! what can't be read found (step 2).

use std::collections::HashMap;

use crate::tables::js_space;
use crate::text::{TextChar, TextPage};

use super::super::drawing::{Drawing, Kind};
use super::super::model::Link;
use super::index::{Box4, Grid, NOTHING, area, holds, join};

/// What a run of characters looks like.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Style {
    /// Index into [`TextPage::fonts`].
    pub font: usize,
    pub colour: u32,
    pub underline: bool,
    pub strike: bool,
    pub shade: Option<u32>,
    /// Index into the page's links.
    pub link: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Ch {
    pub c: char,
    /// The box of its quad.
    pub b: Box4,
    pub base: f64,
    pub size: f64,
    pub space: bool,
    pub style: Style,
}

impl Ch {
    pub fn centre(&self) -> (f64, f64) {
        (
            f64::midpoint(self.b[0], self.b[2]),
            f64::midpoint(self.b[1], self.b[3]),
        )
    }
}

/// A piece of a line.
#[derive(Debug, Clone, Copy)]
pub(super) enum Atom {
    /// A character of the page.
    Ch(usize),
    Space,
    /// A move to the next tab stop, led by dots.
    Tab {
        dots: bool,
    },
    /// A picture as a character: its index and size.
    Picture {
        index: usize,
        width: f64,
        height: f64,
    },
}

#[derive(Debug, Clone)]
pub(super) struct Line {
    pub atoms: Vec<Atom>,
    pub x0: f64,
    pub x1: f64,
    pub base: f64,
    /// The size most of its characters have.
    pub size: f64,
    /// The text block it came from.
    pub block: usize,
    /// Its place in reading order.
    pub order: usize,
    /// Makes a paragraph of its own.
    pub solo: bool,
    /// The colour behind the whole of its paragraph.
    pub shade: Option<u32>,
    /// A label, a tab and text: where the text starts, and where the lines
    /// that go on with it do.
    pub hang: Option<f64>,
}

/// The size most of `sizes` have, to half a point; the first of those that
/// tie.
pub(super) fn common(sizes: impl Iterator<Item = f64>) -> f64 {
    let mut seen: Vec<(f64, usize)> = Vec::new();
    let mut place: HashMap<u64, usize> = HashMap::new();
    for size in sizes {
        let size = half(size);
        let at = *place.entry(size.to_bits()).or_insert_with(|| {
            seen.push((size, 0));
            seen.len().saturating_sub(1)
        });
        if let Some(s) = seen.get_mut(at) {
            s.1 = s.1.saturating_add(1);
        }
    }
    let mut best = (0.0, 0);
    for s in seen {
        if s.1 > best.1 {
            best = s;
        }
    }
    best.0
}

/// To the nearest half point.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn half(v: f64) -> f64 {
    (v * 2.0).round() / 2.0 + 0.0
}

/// The box of the characters of `atoms` that show.
pub(super) fn ink_box(atoms: &[Atom], chars: &[Ch]) -> Box4 {
    atoms
        .iter()
        .filter_map(|a| match a {
            Atom::Ch(i) => chars.get(*i).filter(|c| !c.space),
            _ => None,
        })
        .fold(NOTHING, |b, c| join(b, c.b))
}

impl Line {
    /// A line of `atoms`; `None` when nothing in it shows.
    pub fn new(atoms: Vec<Atom>, chars: &[Ch], block: usize, order: usize) -> Option<Line> {
        let ink = || {
            atoms.iter().filter_map(|a| match a {
                Atom::Ch(i) => chars.get(*i).filter(|c| !c.space),
                _ => None,
            })
        };
        let size = common(ink().map(|c| c.size));
        let base = ink().find(|c| half(c.size) == size).map(|c| c.base)?;
        let b = ink_box(&atoms, chars);
        Some(Line {
            atoms,
            x0: b[0],
            x1: b[2],
            base,
            size,
            block,
            order,
            solo: false,
            shade: None,
            hang: None,
        })
    }

    /// Its own characters, in reading order.
    pub fn chars<'a>(&'a self, chars: &'a [Ch]) -> impl Iterator<Item = &'a Ch> {
        self.atoms.iter().filter_map(|a| match a {
            Atom::Ch(i) => chars.get(*i),
            _ => None,
        })
    }

    /// The characters, with a space for each gap.
    pub fn text(&self, chars: &[Ch]) -> String {
        let text: String = self
            .atoms
            .iter()
            .map(|a| match a {
                Atom::Ch(i) => chars.get(*i).map_or(' ', |c| c.c),
                _ => ' ',
            })
            .collect();
        text.trim_matches(js_space).to_owned()
    }

    /// The box the line takes on the page.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub fn bbox(&self) -> Box4 {
        [
            self.x0,
            self.base - 0.8 * self.size,
            self.x1,
            self.base + 0.2 * self.size,
        ]
    }
}

/// A position that sums and compares: in reach of any page.
fn sane(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(-1e7, 1e7)
    } else {
        0.0
    }
}

/// Every character of the text, in the order of its lines, which is that of
/// [`crate::tables::page_chars`].
pub(super) fn characters(text: &TextPage, links: &[(Box4, Link)]) -> Vec<Ch> {
    let mut boxes = Grid::new(16.0);
    for (b, _) in links {
        boxes.insert(*b);
    }
    let mut out = Vec::new();
    for line in text.lines() {
        for c in &line.chars {
            let b = c.quad.iter().fold(NOTHING, |b, &(x, y)| {
                let (x, y) = (sane(x), sane(y));
                join(b, [x, y, x, y])
            });
            let mut ch = Ch {
                c: c.c,
                b,
                base: sane(c.origin.1),
                size: if c.size.is_finite() {
                    c.size.clamp(0.1, 1e4)
                } else {
                    1.0
                },
                space: js_space(c.c),
                style: Style {
                    font: c.font,
                    colour: c.colour,
                    ..Style::default()
                },
            };
            if !links.is_empty() && !ch.space {
                let (x, y) = ch.centre();
                ch.style.link = boxes
                    .query([x, y, x, y])
                    .into_iter()
                    .find(|&i| links.get(i).is_some_and(|(b, _)| holds(*b, x, y)));
            }
            out.push(ch);
        }
    }
    out
}

// ---- Step 1: hidden text ----

/// What [`hide`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Hidden {
    /// The page is a scan: its text layer is kept and its picture left out.
    pub scan: bool,
}

/// Which characters have a drawn glyph at their place.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn drawn(text: &mut TextPage, drawing: &Drawing) -> Vec<bool> {
    // Outlined text, and the letters of fonts made of drawings (Type 3),
    // are drawn as paths, not as glyphs: letter-sized ones.
    let mut outlines = Grid::new(32.0);
    let mut filled = Grid::new(16.0);
    let mut fills = Vec::new();
    for s in &drawing.shapes {
        let [x0, y0, x1, y1] = s.bbox;
        if s.kind == Kind::Other && s.stroke.is_some() && x1 - x0 < 200.0 && y1 - y0 < 200.0 {
            outlines.insert(s.bbox);
        }
        if let Some(fill) = s.fill
            && x1 - x0 < 100.0
            && y1 - y0 < 100.0
        {
            filled.insert(s.bbox);
            fills.push((s.bbox, fill));
        }
    }
    let mut out = Vec::new();
    for line in text.blocks.iter_mut().flat_map(|b| &mut b.lines) {
        let from = out.len();
        for c in &mut line.chars {
            let radius = (0.35 * c.size).max(0.6);
            let mut glyph = drawing.glyphs.fill_near(c.origin.0, c.origin.1, radius);
            // Set downwards, an ideograph or kana is drawn well off its
            // origin, but about its middle.
            if glyph.is_none() && c.c >= '\u{2e80}' {
                let [x, y] = centre(c);
                glyph = drawing.glyphs.fill_near(x, y, 0.75 * c.size);
            }
            // The page's drawing has the colour as it shows; the text
            // layer's can be wrong for spot and other special colours.
            if let Some(Some(fill)) = glyph {
                c.colour = fill;
            }
            out.push(glyph.is_some() || outlined(&outlines, c) || painted(&filled, &fills, c));
        }
        // The other letters of a glyph that stands for several (a ligature)
        // share its width in equal parts, one after the other.
        for i in (1..line.chars.len()).chain((0..line.chars.len().saturating_sub(1)).rev()) {
            let at = from.saturating_add(i);
            if out.get(at) != Some(&false) {
                continue;
            }
            let part = |j: Option<usize>| {
                let (Some(a), Some(j)) = (line.chars.get(i), j) else {
                    return false;
                };
                out.get(from.saturating_add(j)) == Some(&true)
                    && line.chars.get(j).is_some_and(|b| same_glyph(a, b))
            };
            if (part(i.checked_sub(1)) || part(i.checked_add(1)))
                && let Some(v) = out.get_mut(at)
            {
                *v = true;
            }
        }
    }
    out
}

/// Whether a filled path of the character's colour and size lies on it.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn painted(grid: &Grid, fills: &[(Box4, u32)], c: &TextChar) -> bool {
    let [x, y] = centre(c);
    let reach = 0.3 * c.size;
    grid.query([x - reach, y - reach, x + reach, y + reach])
        .into_iter()
        .take(64)
        .filter_map(|i| fills.get(i))
        .any(|&([x0, y0, x1, y1], fill)| {
            fill == c.colour
                && x1 - x0 <= 1.5 * c.size
                && y1 - y0 <= 1.5 * c.size
                && x0 <= x + reach
                && x1 >= x - reach
                && y0 <= y + reach
                && y1 >= y - reach
        })
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn outlined(outlines: &Grid, c: &TextChar) -> bool {
    let x = c.quad.iter().map(|p| p.0).sum::<f64>() / 4.0;
    let y = c.quad.iter().map(|p| p.1).sum::<f64>() / 4.0;
    !outlines.query([x, y, x, y]).is_empty()
}

/// Whether two neighbours look like equal parts of one glyph.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn same_glyph(a: &TextChar, b: &TextChar) -> bool {
    let span = |c: &TextChar| {
        let [p, q, ..] = c.quad;
        (q.0 - p.0, q.1 - p.1)
    };
    let (w, h) = span(a);
    let (bw, bh) = span(b);
    let (dx, dy) = (b.origin.0 - a.origin.0, b.origin.1 - a.origin.1);
    a.font == b.font
        && a.size == b.size
        && (w - bw).abs() < 1e-6
        && (h - bh).abs() < 1e-6
        && (dx.abs() - w.abs()).abs() < 1e-6
        && (dy.abs() - h.abs()).abs() < 1e-6
}

/// Take out the text nothing shows (D315, step 1). A font that draws some of
/// its characters hides the rest on purpose. One that draws none is an OCR
/// layer, or a font that couldn't be drawn: its text stays, and over a
/// picture it is a scan's, which the text then replaces.
pub(super) fn hide(text: &mut TextPage, drawing: &mut Drawing) -> Hidden {
    let drawn = drawn(text, drawing);
    let mut pictures = Grid::new(64.0);
    for image in &drawing.images {
        pictures.insert(image.bbox);
    }
    // Per font: characters drawn, characters not, and those over a picture.
    let mut fonts = vec![(0usize, 0usize, 0usize); text.fonts.len()];
    for (c, &drawn) in text.lines().flat_map(|l| &l.chars).zip(&drawn) {
        if js_space(c.c) {
            continue;
        }
        let Some(f) = fonts.get_mut(c.font) else {
            continue;
        };
        if drawn {
            f.0 = f.0.saturating_add(1);
        } else {
            f.1 = f.1.saturating_add(1);
            let [x, y] = centre(c);
            if !pictures.query([x, y, x, y]).is_empty() {
                f.2 = f.2.saturating_add(1);
            }
        }
    }
    let scanned: Vec<bool> = fonts
        .iter()
        .map(|&(drawn, undrawn, over)| {
            drawn == 0 && undrawn > 0 && over.saturating_mul(5) >= undrawn.saturating_mul(3)
        })
        .collect();
    let mut at = 0usize;
    let mut kept = Vec::new();
    for block in &mut text.blocks {
        for line in &mut block.lines {
            line.chars.retain_mut(|c| {
                let shown = drawn.get(at).copied().unwrap_or(true);
                at = at.saturating_add(1);
                if scanned.get(c.font) == Some(&true) {
                    c.colour = 0;
                    kept.push(centre(c));
                    return true;
                }
                shown || js_space(c.c) || fonts.get(c.font).is_none_or(|f| f.0 == 0)
            });
        }
        block
            .lines
            .retain(|l| l.chars.iter().any(|c| !js_space(c.c)));
    }
    text.blocks.retain(|b| !b.lines.is_empty());
    drop_drawings_of(text, drawing);
    let scan = drop_scans(text, drawing, &kept);
    Hidden { scan }
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn centre(c: &TextChar) -> [f64; 2] {
    [
        c.quad.iter().map(|p| p.0).sum::<f64>() / 4.0,
        c.quad.iter().map(|p| p.1).sum::<f64>() / 4.0,
    ]
}

/// Leave out the small pictures that draw a symbol the text has, as colour
/// emoji are drawn: it would show twice.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn drop_drawings_of(text: &TextPage, drawing: &mut Drawing) {
    let mut symbols = Grid::new(32.0);
    let mut sizes = Vec::new();
    for c in text.lines().flat_map(|l| &l.chars) {
        let [x, y] = centre(c);
        if c.c >= '\u{2600}' && !c.c.is_alphabetic() {
            symbols.insert([x, y, x, y]);
            sizes.push(c.size);
        }
    }
    if sizes.is_empty() {
        return;
    }
    drawing.images.retain(|image| {
        let height = image.bbox[3] - image.bbox[1];
        !symbols
            .query(image.bbox)
            .into_iter()
            .any(|i| sizes.get(i).is_some_and(|&s| height <= 3.0 * s))
    });
}

/// Leave out the pictures of half a page or more that lie under a scan's
/// text.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn drop_scans(text: &TextPage, drawing: &mut Drawing, under: &[[f64; 2]]) -> bool {
    if under.is_empty() {
        return false;
    }
    let page = text.width * text.height;
    let before = drawing.images.len();
    let mut large = 0;
    drawing.images.retain(|image| {
        if area(image.bbox) < 0.5 * page || large >= 8 {
            return true;
        }
        large += 1;
        !under.iter().any(|&[x, y]| holds(image.bbox, x, y))
    });
    drawing.images.len() < before
}

// ---- Step 2: text that can't be read ----

/// A character that says nothing: unmapped, private or a control, but not
/// the bullets fonts keep in the private area.
pub(super) fn unreadable(c: char) -> bool {
    match c {
        '\u{f0a7}' | '\u{f0b7}' | '\u{f0d8}' | '\u{f0fc}' | '\u{f076}' | '\u{f0a8}' => false,
        '\u{fffd}' => true,
        '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{10ffff}' => true,
        _ => c.is_control() && !js_space(c),
    }
}

/// Whether over 40% of the characters that show, at least `least`, can't be
/// read.
pub(super) fn garbled<'a>(chars: impl Iterator<Item = &'a Ch>, least: usize) -> bool {
    let (mut bad, mut all) = (0usize, 0usize);
    for c in chars.filter(|c| !c.space) {
        all = all.saturating_add(1);
        bad = bad.saturating_add(usize::from(unreadable(c.c)));
    }
    bad >= least.min(all).max(1) && all >= least && bad.saturating_mul(5) > all.saturating_mul(2)
}
