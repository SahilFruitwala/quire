//! What on a page is a picture (step 5): images and shapes near each other
//! are taken together, and are one picture, a drawing to render, a box round
//! text, or a background.

use crate::tables::Found;

use super::super::drawing::{Drawing, Kind, inked};
use super::super::model::Border;
use super::chars::{Atom, Ch, Line};
use super::decor::Decor;
use super::index::{Box4, Grid, area, holds, join, overlap};

/// Boxes closer than this belong together.
const NEAR: f64 = 6.0;
/// Most groups open at once while they are gathered.
const OPEN: usize = 512;

/// How a picture is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shown {
    /// The image of this place in the drawing, as it is.
    Image(usize),
    /// Drawn from the page by the caller.
    Region,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Art {
    pub bbox: Box4,
    pub shown: Shown,
    /// Lies under the text.
    pub behind: bool,
}

/// A rectangle round or behind lines of text: a one-cell table.
#[derive(Debug, Clone)]
pub(super) struct Boxed {
    pub bbox: Box4,
    pub border: Option<Border>,
    pub shade: Option<u32>,
    /// The lines in it, by their places in reading order.
    pub lines: Vec<usize>,
}

/// A horizontal line that goes with no characters.
#[derive(Debug, Clone, Copy)]
pub(super) struct PageRule {
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub border: Border,
}

#[derive(Default)]
pub(super) struct Figures {
    pub art: Vec<Art>,
    pub boxes: Vec<Boxed>,
    pub rules: Vec<PageRule>,
    /// The page's colour, when it isn't white.
    pub background: Option<u32>,
    /// The characters that are part of a picture.
    pub taken: Vec<bool>,
}

#[derive(Clone, Copy)]
enum What {
    Image(usize),
    Rect(usize),
    Rule(usize),
    Other,
}

struct Cluster {
    bbox: Box4,
    members: Vec<What>,
}

/// The page as this pass sees it.
pub(super) struct Page<'a> {
    pub drawing: &'a Drawing<'a>,
    pub lines: &'a [Line],
    pub chars: &'a [Ch],
    /// The characters in tables, which no picture takes.
    pub tabled: &'a [bool],
    pub tables: &'a [Found],
    pub width: f64,
    pub height: f64,
    /// The width of the page's text.
    pub text_width: f64,
    /// Per font, whether it is one that sets mathematics.
    pub mathematics: &'a [bool],
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn grown(b: Box4, by: f64) -> Box4 {
    [b[0] - by, b[1] - by, b[2] + by, b[3] + by]
}

fn size_of(b: Box4) -> (f64, f64) {
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    let size = (b[2] - b[0], b[3] - b[1]);
    size
}

/// Gather boxes that are near each other, sweeping from the left.
fn cluster(mut items: Vec<(Box4, What)>) -> Vec<Cluster> {
    items.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
    let mut open: Vec<Cluster> = Vec::new();
    let mut done = Vec::new();
    for (bbox, what) in items {
        #[allow(clippy::arithmetic_side_effects)] // f64 only
        let passed = bbox[0] - NEAR;
        let mut i = 0;
        while i < open.len() {
            if open.get(i).is_some_and(|c| c.bbox[2] < passed) {
                done.push(open.swap_remove(i));
            } else {
                i = i.saturating_add(1);
            }
        }
        let mut new = Cluster {
            bbox,
            members: vec![what],
        };
        while let Some(at) = open
            .iter()
            .position(|c| overlap(grown(new.bbox, NEAR), c.bbox))
        {
            let mut other = open.swap_remove(at);
            new.bbox = join(new.bbox, other.bbox);
            if other.members.len() > new.members.len() {
                std::mem::swap(&mut other.members, &mut new.members);
            }
            new.members.append(&mut other.members);
        }
        if open.len() >= OPEN {
            done.push(open.swap_remove(0));
        }
        open.push(new);
    }
    done.append(&mut open);
    done.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then(a.bbox[0].total_cmp(&b.bbox[0]))
    });
    done
}

/// Everything that could be part of a picture: not a table's, not used up as
/// decoration, not the ink of a character, not the page's own background.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn candidates(page: &Page, decor: &Decor, background: &mut Option<u32>) -> Vec<(Box4, What)> {
    let mut glyphs = Grid::new(16.0);
    for c in page.chars.iter().filter(|c| !c.space) {
        glyphs.insert(grown(c.b, 0.25 * c.size + 2.0));
    }
    let boxes: Vec<Box4> = page
        .chars
        .iter()
        .filter(|c| !c.space)
        .map(|c| c.b)
        .collect();
    let inside_one = |b: Box4| {
        let (w, h) = size_of(b);
        let (x, y) = (f64::midpoint(b[0], b[2]), f64::midpoint(b[1], b[3]));
        glyphs.query([x, y, x, y]).into_iter().any(|i| {
            boxes.get(i).is_some_and(|&c| {
                let (cw, ch) = size_of(c);
                let room = 0.25 * ch + 2.0;
                let around = grown(c, room);
                b[0] >= around[0]
                    && b[1] >= around[1]
                    && b[2] <= around[2]
                    && b[3] <= around[3]
                    && w <= 1.6 * cw.max(ch)
                    && h <= 1.6 * cw.max(ch)
            })
        })
    };
    let tabled = |b: Box4| {
        page.tables.iter().take(300).any(|t| {
            let t = grown(t.table.bbox, 3.0);
            holds(t, f64::midpoint(b[0], b[2]), f64::midpoint(b[1], b[3]))
                && area(b) <= 1.2 * area(t)
        })
    };
    let whole = page.width * page.height;
    let mut out = Vec::new();
    for (i, s) in page.drawing.shapes.iter().enumerate() {
        let white = s.fill.is_none_or(|c| !inked(c)) && s.stroke.is_none_or(|(c, _)| !inked(c));
        if s.alpha < 0.05 || decor.shapes.get(i) == Some(&true) {
            continue;
        }
        let (w, h) = size_of(s.bbox);
        if s.kind == Kind::Rect && s.fill.is_some() && area(s.bbox) >= 0.9 * whole {
            *background = s.fill.filter(|&c| inked(c));
            continue;
        }
        let frame = s.kind == Kind::Rect && w >= 0.8 * page.width && h >= 0.8 * page.height;
        if white || frame || tabled(s.bbox) || inside_one(s.bbox) {
            continue;
        }
        let what = match s.kind {
            Kind::Rect => What::Rect(i),
            Kind::Rule => What::Rule(i),
            Kind::Other => What::Other,
        };
        out.push((s.bbox, what));
    }
    for (i, image) in page.drawing.images.iter().enumerate() {
        let (w, h) = size_of(image.bbox);
        if w >= 2.0 && h >= 2.0 && !inside_one(image.bbox) {
            out.push((image.bbox, What::Image(i)));
        }
    }
    out
}

/// Lines and characters by place.
struct Lines<'a> {
    lines: &'a [Line],
    grid: Grid,
}

impl Lines<'_> {
    /// The lines whose middles are in the box.
    fn inside(&self, b: Box4) -> Vec<usize> {
        self.grid
            .query(b)
            .into_iter()
            .filter(|&i| {
                self.lines.get(i).is_some_and(|l| {
                    let [x0, y0, x1, y1] = l.bbox();
                    holds(b, f64::midpoint(x0, x1), f64::midpoint(y0, y1))
                })
            })
            .collect()
    }

    /// The lines wholly in the rectangle; `None` if one crosses its edge.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn held(&self, b: Box4) -> Option<Vec<usize>> {
        let mut out = Vec::new();
        for i in self.grid.query(b) {
            let Some(l) = self.lines.get(i) else { continue };
            let y = l.base - 0.3 * l.size;
            if !(y > b[1] && y < b[3]) || l.x1 < b[0] + 1.0 || l.x0 > b[2] - 1.0 {
                continue;
            }
            if l.x0 < b[0] - 2.0 || l.x1 > b[2] + 2.0 {
                return None;
            }
            out.push(i);
        }
        Some(out)
    }
}

/// Whether the character would hardly show on white.
#[allow(clippy::arithmetic_side_effects)] // three bytes, of u32
fn light(c: &Ch) -> bool {
    let [_, r, g, b] = c.style.colour.to_be_bytes();
    // Its luma, of 255.
    2 * u32::from(r) + 7 * u32::from(g) + u32::from(b) >= 10 * 170
}

/// Make boxes of the rectangles that hold lines, the largest first.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn boxed(
    page: &Page,
    lines: &Lines,
    rects: &[usize],
    used: &mut [bool],
    out: &mut Figures,
    shades: &mut Vec<(usize, u32)>,
) {
    let mut found: Vec<Boxed> = Vec::new();
    for &i in rects {
        let Some(s) = page.drawing.shapes.get(i) else {
            continue;
        };
        let border = s
            .stroke
            .filter(|&(c, _)| inked(c))
            .map(|(colour, width)| Border {
                width: width.clamp(0.25, 12.0),
                colour,
            });
        let shade = s.fill.filter(|&c| inked(c));
        // A box filled and outlined is one box.
        let same = |a: &Box4| a.iter().zip(&s.bbox).all(|(a, b)| (a - b).abs() <= 2.0);
        match found.iter_mut().take(64).find(|b| same(&b.bbox)) {
            Some(b) => {
                b.border = b.border.or(border);
                b.shade = b.shade.or(shade);
            }
            None => found.push(Boxed {
                bbox: s.bbox,
                border,
                shade,
                lines: Vec::new(),
            }),
        }
    }
    found.sort_by(|a, b| area(b.bbox).total_cmp(&area(a.bbox)));
    for mut b in found {
        let mut held = lines.held(b.bbox).unwrap_or_default();
        held.retain(|&i| used.get(i) == Some(&false));
        let Some(first) = held.first().and_then(|&i| page.lines.get(i)) else {
            continue;
        };
        let (w, h) = size_of(b.bbox);
        if held.len() == 1 && b.border.is_none() && h <= 3.0 * first.size {
            // Light text needs the fill behind it, however short the fill.
            if let (Some(shade), Some(&at)) = (b.shade, held.first())
                && (w >= 0.85 * page.text_width || first.chars(page.chars).all(light))
            {
                shades.push((at, shade));
            }
            continue;
        }
        for &i in &held {
            if let Some(u) = used.get_mut(i) {
                *u = true;
            }
        }
        b.lines = held
            .iter()
            .filter_map(|&i| page.lines.get(i).map(|l| l.order))
            .collect();
        out.boxes.push(b);
    }
}

/// How much of a line must lie in a region for all of it to go in.
fn mostly(inside: usize, all: usize) -> bool {
    inside > 0 && inside.saturating_mul(4) >= all
}

/// How many of the line's characters show, and how many of them lie in `b`.
fn share(page: &Page, line: &Line, b: Box4) -> (usize, usize) {
    let (mut inside, mut all) = (0usize, 0usize);
    for c in line.chars(page.chars).filter(|c| !c.space) {
        all = all.saturating_add(1);
        let (x, y) = c.centre();
        inside = inside.saturating_add(usize::from(holds(b, x, y)));
    }
    (inside, all)
}

/// Take the characters of a region, after widening it to the lines that
/// reach well into it: a picture never cuts a line in two.
fn region(page: &Page, lines: &Lines, mut bbox: Box4, taken: &mut [bool]) -> Box4 {
    for i in lines.grid.query(bbox) {
        let Some(l) = page.lines.get(i) else { continue };
        let (inside, all) = share(page, l, bbox);
        if mostly(inside, all) {
            bbox = join(bbox, l.bbox());
        }
    }
    let [x0, y0, x1, y1] = grown(bbox, 1.0);
    let bbox = [
        x0.max(0.0),
        y0.max(0.0),
        x1.min(page.width),
        y1.min(page.height),
    ];
    for i in lines.grid.query(bbox) {
        let Some(l) = page.lines.get(i) else { continue };
        let (inside, all) = share(page, l, bbox);
        if !mostly(inside, all) {
            continue;
        }
        for atom in &l.atoms {
            if let Atom::Ch(c) = atom
                && page.tabled.get(*c) == Some(&false)
                && let Some(t) = taken.get_mut(*c)
            {
                *t = true;
            }
        }
    }
    bbox
}

/// Sort out one group.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn classify(
    page: &Page,
    lines: &Lines,
    group: &Cluster,
    used: &mut [bool],
    out: &mut Figures,
    shades: &mut Vec<(usize, u32)>,
) {
    let mut images = Vec::new();
    let mut rects = Vec::new();
    let mut rules = Vec::new();
    let mut others = 0usize;
    for what in &group.members {
        match *what {
            What::Image(i) => images.push(i),
            What::Rect(i) => rects.push(i),
            What::Rule(i) => rules.push(i),
            What::Other => others = others.saturating_add(1),
        }
    }
    let inside = lines.inside(group.bbox);
    let long = inside
        .iter()
        .filter_map(|&i| page.lines.get(i))
        .filter(|l| l.atoms.len() >= 30)
        .count();
    let prose =
        long >= 3 || (area(group.bbox) >= 0.6 * page.width * page.height && !inside.is_empty());
    let behind = |out: &mut Figures, images: &[usize]| {
        for &i in images {
            if let Some(image) = page.drawing.images.get(i) {
                out.art.push(Art {
                    bbox: image.bbox,
                    shown: if image.plain && image.upright {
                        Shown::Image(i)
                    } else {
                        Shown::Region
                    },
                    behind: true,
                });
            }
        }
    };
    let (w, h) = size_of(group.bbox);
    // One image, with at most a frame round it.
    let single = match images.as_slice() {
        [i] if others == 0 => page.drawing.images.get(*i).filter(|image| {
            let frame = grown(image.bbox, 3.0);
            rects.iter().chain(&rules).all(|&s| {
                page.drawing.shapes.get(s).is_some_and(|s| {
                    s.bbox[0] >= frame[0]
                        && s.bbox[1] >= frame[1]
                        && s.bbox[2] <= frame[2]
                        && s.bbox[3] <= frame[3]
                })
            })
        }),
        _ => None,
    };
    if let (Some(image), [i]) = (single, images.as_slice()) {
        // Text lying on an image that stays as it is stays text, so the
        // image goes under it and takes no room of its own.
        if prose || (image.plain && image.upright && !inside.is_empty()) {
            behind(out, &images);
        } else {
            let shown = if image.plain && image.upright {
                Shown::Image(*i)
            } else {
                Shown::Region
            };
            let bbox = if shown == Shown::Region {
                region(page, lines, image.bbox, &mut out.taken)
            } else {
                image.bbox
            };
            out.art.push(Art {
                bbox,
                shown,
                behind: false,
            });
        }
        return;
    }
    if images.is_empty() && others == 0 {
        if rects.is_empty() {
            // A drawing of many straight lines, else lines on their own.
            if rules.len() < 8 || w < 40.0 || h < 40.0 || !inside.is_empty() {
                for &i in &rules {
                    rule(page, i, out);
                }
                return;
            }
        } else {
            let decorative = rects.iter().take(2000).all(|&i| {
                page.drawing
                    .shapes
                    .get(i)
                    .is_some_and(|s| lines.held(s.bbox).is_some_and(|held| !held.is_empty()))
            });
            if decorative || prose {
                boxed(page, lines, &rects, used, out, shades);
                return;
            }
        }
    } else if prose {
        behind(out, &images);
        boxed(page, lines, &rects, used, out, shades);
        return;
    }
    if w >= 8.0 && h >= 8.0 {
        let bbox = region(page, lines, group.bbox, &mut out.taken);
        out.art.push(Art {
            bbox,
            shown: Shown::Region,
            behind: false,
        });
    }
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn rule(page: &Page, shape: usize, out: &mut Figures) {
    let Some(s) = page.drawing.shapes.get(shape) else {
        return;
    };
    let (w, h) = size_of(s.bbox);
    if w < h {
        return;
    }
    let (colour, width) = s.stroke.unwrap_or((s.fill.unwrap_or(0), h));
    out.rules.push(PageRule {
        at: f64::midpoint(s.bbox[1], s.bbox[3]),
        from: s.bbox[0],
        to: s.bbox[2],
        border: Border {
            width: width.clamp(0.25, 12.0),
            colour,
        },
    });
}

/// The pictures, boxes and loose lines of a page. `shades` gets the lines
/// whose whole paragraph is shaded.
pub(super) fn figures(page: &Page, decor: &Decor, shades: &mut Vec<(usize, u32)>) -> Figures {
    let mut out = Figures {
        taken: vec![false; page.chars.len()],
        ..Figures::default()
    };
    let items = candidates(page, decor, &mut out.background);
    let mut grid = Grid::new(32.0);
    for l in page.lines {
        grid.insert(l.bbox());
    }
    let lines = Lines {
        lines: page.lines,
        grid,
    };
    let mut used = vec![false; page.lines.len()];
    for group in cluster(items).iter().take(2000) {
        classify(page, &lines, group, &mut used, &mut out, shades);
    }
    equations(page, &lines, &mut out);
    out
}

/// Whether a line is mathematics set apart from the text: indented, with
/// signs from a mathematics font and hardly a word.
#[allow(clippy::arithmetic_side_effects)] // f64 and counts of one line
fn displayed(page: &Page, line: &Line, left: f64) -> bool {
    if line.x0 < left + 2.0 * line.size {
        return false;
    }
    let (mut signs, mut all, mut words, mut run) = (0usize, 0usize, 0usize, 0usize);
    for c in line.chars(page.chars) {
        let math = page.mathematics.get(c.style.font) == Some(&true);
        if !c.space {
            all += 1;
            signs += usize::from(math);
        }
        run = if !math && !c.space && c.c.is_ascii_alphabetic() {
            run + 1
        } else {
            0
        };
        // Three letters in a row make a word; "sin" or "max" are few.
        words += match run {
            0..=2 => 0,
            3 => 3,
            _ => 1,
        };
    }
    signs > 0 && 4 * signs >= all && words <= 6
}

/// Take display equations as pictures: Word has no use for their letters
/// set loose.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn equations(page: &Page, lines: &Lines, out: &mut Figures) {
    if !page.mathematics.contains(&true) {
        return;
    }
    let left = page.lines.iter().map(|l| l.x0).fold(page.width, f64::min);
    let mut found: Vec<&Line> = page
        .lines
        .iter()
        .filter(|l| displayed(page, l, left))
        .collect();
    found.sort_by(|a, b| a.base.total_cmp(&b.base));
    let mut groups: Vec<Box4> = Vec::new();
    for l in found.into_iter().take(500) {
        let b = l.bbox();
        match groups.last_mut() {
            Some(g) if b[1] - g[3] < l.size => *g = join(*g, b),
            _ => groups.push(b),
        }
    }
    for group in groups {
        // Not what a picture or a table already holds.
        let untaken = lines.inside(group).into_iter().any(|i| {
            page.lines.get(i).is_some_and(|l| {
                l.atoms.iter().any(|a| {
                    matches!(a, Atom::Ch(c) if out.taken.get(*c) == Some(&false)
                        && page.tabled.get(*c) == Some(&false))
                })
            })
        });
        if untaken {
            out.art.push(Art {
                bbox: region(page, lines, group, &mut out.taken),
                shown: Shown::Region,
                behind: false,
            });
        }
    }
}

/// Whether a font of this name sets mathematics.
pub(super) fn sets_mathematics(name: &str) -> bool {
    [
        "CMMI", "CMSY", "CMEX", "MSAM", "MSBM", "Math", "Symbol", "STIX",
    ]
    .iter()
    .any(|m| name.contains(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_boxes_gather_and_far_ones_stay_apart() {
        let at = |x: f64, y: f64| ([x, y, x + 10.0, y + 10.0], What::Other);
        let groups = cluster(vec![
            at(0.0, 0.0),
            at(100.0, 0.0),
            at(14.0, 4.0),
            at(27.0, 0.0),
        ]);
        let mut boxes: Vec<Box4> = groups.iter().map(|g| g.bbox).collect();
        boxes.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(boxes, [[0.0, 0.0, 37.0, 14.0], [100.0, 0.0, 110.0, 10.0]]);
    }

    #[test]
    fn many_shapes_at_once_are_one_group() {
        let items: Vec<_> = (0..50_000)
            .map(|i| {
                let x = f64::from(i % 200) * 2.0;
                let y = f64::from(i / 200) * 2.0;
                ([x, y, x + 1.0, y + 1.0], What::Other)
            })
            .collect();
        assert_eq!(cluster(items).len(), 1);
    }
}
