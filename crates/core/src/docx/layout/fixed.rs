//! Pages that can't flow, as advertisements, newspapers, slides and covers:
//! a picture of all but the text, with each block of text in a box at its
//! place. [`fixed`] says which pages those are.

use std::collections::HashMap;

use crate::text::TextPage;

use super::super::drawing::{Drawing, Kind, inked};
use super::super::model::{Align, Block, Float, Inline, Paragraph, Placed, TextBox, Wrap};
use super::chars::{Ch, Line, common};
use super::flow::{Col, Item, Zone};
use super::index::{Box4, Grid, NOTHING, area, holds, join};
use super::page::Sheet;
use super::paragraph::{Column, Para, paragraphs};
use super::rows::{rows, tabbed};
use super::runs::Source;
use super::tables::blocks;

/// Most boxes of text on a page; past that the rest join the last.
const MAX_BOXES: usize = 800;

/// Lines that stand together.
pub(super) struct Group {
    /// Their places in the list of lines.
    pub lines: Vec<usize>,
    pub bbox: Box4,
    /// Holds no letter or digit: a border of stars, a row of dots.
    ornament: bool,
}

/// The lines of one text block that overlap across and follow closely; a
/// block whose lines lie side by side, or far apart, makes several groups.
#[allow(clippy::arithmetic_side_effects)] // f64 and in-range indices
pub(super) fn groups(lines: &[Line], chars: &[Ch]) -> Vec<Group> {
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by_key(|&i| lines.get(i).map_or((0, 0), |l| (l.block, l.order)));
    let mut out: Vec<Group> = Vec::new();
    // Where the current block's groups begin.
    let (mut block, mut from) = (usize::MAX, 0);
    for i in order {
        let Some(l) = lines.get(i) else { continue };
        if l.block != block {
            (block, from) = (l.block, out.len());
        }
        let b = l.bbox();
        // Ornaments share no box with words: their rows don't match.
        let ornament = !l.chars(chars).any(|c| c.c.is_alphanumeric());
        let near = |g: &Group| {
            g.ornament == ornament
                && b[0] < g.bbox[2]
                && b[2] > g.bbox[0]
                && b[1] - g.bbox[3] <= 0.8 * l.size
                && b[3] > g.bbox[3] - 0.5 * l.size
        };
        let start = from.max(out.len().saturating_sub(8));
        let found = out.get(start..).and_then(|g| g.iter().rposition(near));
        match found
            .map(|k| start + k)
            .or_else(|| (out.len() >= MAX_BOXES).then(|| out.len() - 1))
        {
            Some(k) => {
                if let Some(g) = out.get_mut(k) {
                    g.lines.push(i);
                    g.bbox = join(g.bbox, b);
                }
            }
            None => out.push(Group {
                lines: vec![i],
                bbox: b,
                ornament,
            }),
        }
    }
    out
}

/// What tells that a page was laid out freely.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Signs {
    /// Characters that show, and those of them that lie on a picture or on
    /// art that is no rectangle.
    pub chars: usize,
    pub covered: usize,
    /// Lines that lie over a line of another text block.
    pub overlaps: usize,
    /// The share of the page under pictures, art and large coloured boxes,
    /// in percent.
    pub painted: usize,
    /// Most long blocks side by side, and whether they start or end at
    /// different heights.
    pub columns: usize,
    pub uneven: bool,
    /// Times the page goes from one column to several or back.
    pub changes: usize,
    /// Directions its text runs in.
    pub angles: usize,
    /// Small blocks that stand in no row and at no common edge.
    pub scattered: usize,
    /// Big pictures with text on both sides.
    pub straddled: usize,
    /// Blocks of text, and tables.
    pub groups: usize,
    pub tables: usize,
    /// The usual size of its text, and whether it lies on its side.
    pub body: f64,
    pub wide: bool,
}

/// Whether the page should be laid out as it is, not as text that flows.
/// Letters, reports, papers in one or two columns, forms and tables have
/// none of these signs, and stay text that can be edited.
pub(super) fn fixed(s: &Signs) -> bool {
    // A title or a third of the text on a picture.
    let on_art = s.covered >= 20 && s.covered.saturating_mul(3) >= s.chars;
    // A cover or an advertisement: few words and much colour.
    let display = s.chars <= 300 && s.painted >= 30;
    // A leaflet: much colour among several blocks of text, some of it on
    // the colour. A report's figure has no text on it.
    let leaflet = s.painted >= 25 && s.groups >= 4 && s.tables == 0 && s.covered >= 10;
    // A slide: a wide page of few, large words.
    let slide = s.wide && s.tables == 0 && s.chars <= 600 && s.body >= 16.0;
    on_art
        || display
        || leaflet
        || slide
        || s.overlaps >= 1
        || (s.columns >= 3 && s.uneven)
        || s.changes > 4
        || s.angles >= 3
        || s.scattered > 8
        || s.straddled >= 1
}

/// The pictures and filled art that is no rectangle, large enough to lie
/// under text or between it.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn art(drawing: &Drawing, page: f64) -> Vec<Box4> {
    let shapes = drawing
        .shapes
        .iter()
        .filter(|s| s.kind == Kind::Other && s.alpha >= 0.3 && s.fill.is_some_and(inked))
        .map(|s| s.bbox);
    drawing
        .images
        .iter()
        .map(|i| i.bbox)
        .chain(shapes)
        .filter(|&b| area(b) >= 0.002 * page)
        .take(2000)
        .collect()
}

/// The lines that lie over a line of another block, as text printed over
/// text does. Lines set solid only touch.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
fn overlaps(groups: &[Group], lines: &[Line]) -> usize {
    let mut near = Grid::new(64.0);
    let mut placed: Vec<(usize, Box4)> = Vec::new();
    let mut count = 0;
    for (g, group) in groups.iter().enumerate() {
        for l in group.lines.iter().filter_map(|&i| lines.get(i)) {
            let b = l.bbox();
            let over = near.query(b).into_iter().take(64).any(|k| {
                placed.get(k).is_some_and(|&(other, o)| {
                    other != g
                        && b[3].min(o[3]) - b[1].max(o[1]) > 0.4 * l.size
                        && b[2].min(o[2]) - b[0].max(o[0]) > 4.0 * l.size
                })
            });
            count += usize::from(over);
            near.insert(b);
            placed.push((g, b));
        }
    }
    count
}

/// The share of the page, in percent, under pictures, art and large boxes of
/// colour, told by the middles of 400 cells, so that what lies over another
/// counts once.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
fn painted(art: &[Box4], drawing: &Drawing, (width, height): (f64, f64)) -> usize {
    let page = width * height;
    let boxes = drawing
        .shapes
        .iter()
        .filter(|s| s.kind == Kind::Rect && s.fill.is_some_and(inked) && s.alpha >= 0.3)
        .map(|s| s.bbox)
        .filter(|&b| area(b) >= 0.2 * page);
    let mut cells = [false; 400];
    for b in art.iter().copied().chain(boxes).take(4000) {
        let rows = (0..20u8).flat_map(|y| (0..20u8).map(move |x| (x, y)));
        for (cell, (x, y)) in cells.iter_mut().zip(rows) {
            let x = (f64::from(x) + 0.5) * width / 20.0;
            let y = (f64::from(y) + 0.5) * height / 20.0;
            *cell = *cell || holds(b, x, y);
        }
    }
    cells.iter().filter(|&&c| c).count() / 4
}

/// How often the page's lines change between standing alone and beside each
/// other, counting only stretches of three rows and more.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
fn changes(lines: &[&Line]) -> usize {
    let mut rows: Vec<(f64, f64, f64, f64)> = lines
        .iter()
        .map(|l| {
            let b = l.bbox();
            (b[1], b[3], b[0], b[2])
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    // For each row: whether something stands beside something, with a gap.
    let mut beside: Vec<bool> = Vec::new();
    let mut spans: Vec<(f64, f64)> = Vec::new();
    let mut bottom = f64::NEG_INFINITY;
    let close = |spans: &mut Vec<(f64, f64)>, beside: &mut Vec<bool>| {
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut reach = f64::NEG_INFINITY;
        let mut parts = 0usize;
        for &(a, b) in spans.iter() {
            parts += usize::from(a - reach > 12.0);
            reach = reach.max(b);
        }
        if !spans.is_empty() {
            beside.push(parts > 1);
        }
        spans.clear();
    };
    for (top, low, left, right) in rows {
        if top >= bottom {
            close(&mut spans, &mut beside);
            bottom = low;
        }
        bottom = bottom.max(low);
        spans.push((left, right));
    }
    close(&mut spans, &mut beside);
    let mut stretches = beside.chunk_by(|a, b| a == b);
    let mut last = stretches.next().and_then(|s| s.first().copied());
    let mut count = 0;
    for s in stretches {
        if s.len() >= 3 && s.first().copied() != last {
            count += 1;
            last = s.first().copied();
        }
    }
    count
}

/// The most long blocks side by side at one height, and whether those start
/// or end unevenly.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
fn side_by_side(groups: &[Group], height: f64) -> (usize, bool) {
    let long: Vec<Box4> = groups
        .iter()
        .filter(|g| g.lines.len() >= 5)
        .map(|g| g.bbox)
        .take(200)
        .collect();
    let mut most = (0, false);
    for a in &long {
        let y = f64::midpoint(a[1], a[3]);
        let mut level: Vec<Box4> = long
            .iter()
            .filter(|b| b[1] <= y && b[3] >= y)
            .copied()
            .collect();
        level.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut reach = f64::NEG_INFINITY;
        level.retain(|b| {
            let apart = b[0] >= reach - 2.0;
            if apart {
                reach = b[2];
            }
            apart
        });
        if level.len() > most.0 {
            let spread = |k: usize| {
                let v = level.iter().map(|b| b.get(k).copied().unwrap_or(0.0));
                v.clone().fold(f64::NEG_INFINITY, f64::max) - v.fold(f64::INFINITY, f64::min)
            };
            most = (
                level.len(),
                spread(1) > 0.05 * height || spread(3) > 0.1 * height,
            );
        }
    }
    most
}

/// Small blocks that share neither a baseline nor, with two others, a left
/// edge.
#[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)] // f64 only
fn scattered(groups: &[Group], lines: &[Line], width: f64) -> usize {
    let bin = |v: f64| (v / 4.0).round() as i64;
    let mut lefts: HashMap<i64, usize> = HashMap::new();
    let mut bases: HashMap<i64, usize> = HashMap::new();
    let first = |g: &Group| g.lines.first().and_then(|&i| lines.get(i));
    for g in groups {
        *lefts.entry(bin(g.bbox[0])).or_default() += 1;
        if let Some(l) = first(g) {
            *bases.entry(bin(l.base)).or_default() += 1;
        }
    }
    let near = |map: &HashMap<i64, usize>, k: i64| {
        (k - 1..=k + 1).filter_map(|k| map.get(&k)).sum::<usize>()
    };
    groups
        .iter()
        .filter(|g| {
            g.lines.len() <= 2
                && g.bbox[2] - g.bbox[0] < 0.3 * width
                && near(&lefts, bin(g.bbox[0])) < 3
                && first(g).is_some_and(|l| near(&bases, bin(l.base)) < 2)
        })
        .count()
}

/// Pictures with two lines or more wholly on each side of them.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
fn straddled(art: &[Box4], lines: &[&Line], page: f64) -> usize {
    art.iter()
        .filter(|&&b| area(b) >= 0.04 * page && area(b) <= 0.85 * page)
        .take(50)
        .filter(|b| {
            let level = lines.iter().filter(|l| l.base > b[1] && l.base < b[3]);
            let left = level.clone().filter(|l| l.x1 <= b[0] + 2.0).count();
            let right = level.filter(|l| l.x0 >= b[2] - 2.0).count();
            left >= 2 && right >= 2
        })
        .count()
}

/// Measure a page. `tables` are its tables, whose text tells nothing.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
pub(super) fn signs(
    lines: &[Line],
    chars: &[Ch],
    drawing: &Drawing,
    tables: &[Box4],
    text: &TextPage,
    (width, height): (f64, f64),
) -> Signs {
    let page = width * height;
    let art = art(drawing, page);
    let mut under = Grid::new(64.0);
    for &b in &art {
        under.insert(b);
    }
    let free: Vec<Line> = lines
        .iter()
        .filter(|l| {
            let (x, y) = (f64::midpoint(l.x0, l.x1), l.base - 0.3 * l.size);
            !tables.iter().take(100).any(|&t| holds(t, x, y))
        })
        .cloned()
        .collect();
    let shown = chars.iter().filter(|c| !c.space);
    let covered = shown
        .clone()
        .filter(|c| {
            let (x, y) = c.centre();
            under
                .query([x, y, x, y])
                .into_iter()
                .any(|i| art.get(i).is_some_and(|&b| holds(b, x, y)))
        })
        .count();
    let groups = groups(&free, chars);
    let overlaps = overlaps(&groups, &free);
    let all: Vec<&Line> = free.iter().collect();
    let mut angles: HashMap<i64, usize> = HashMap::new();
    for l in text.lines() {
        #[allow(clippy::cast_possible_truncation)] // under a turn
        let turn = (l.dir.1.atan2(l.dir.0).to_degrees() / 10.0).round() as i64;
        *angles.entry(turn).or_default() += l.chars.len();
    }
    let (columns, uneven) = side_by_side(&groups, height);
    Signs {
        chars: shown.count(),
        covered,
        overlaps,
        painted: painted(&art, drawing, (width, height)),
        columns,
        uneven,
        changes: changes(&all),
        angles: angles.values().filter(|&&n| n >= 5).count(),
        scattered: scattered(&groups, &free, width),
        straddled: straddled(&art, &all, page),
        groups: groups.len(),
        tables: tables.len(),
        body: common(chars.iter().filter(|c| !c.space).map(|c| c.size)),
        wide: width > height,
    }
}

/// The part of the page where anything but text is drawn; `None` when
/// nothing is.
fn drawn_part(drawing: &Drawing, (width, height): (f64, f64)) -> Option<Box4> {
    let shapes = drawing
        .shapes
        .iter()
        .filter(|s| {
            s.alpha >= 0.05
                && (s.fill.is_some_and(inked) || s.stroke.is_some_and(|(c, _)| inked(c)))
        })
        .map(|s| s.bbox);
    let all = shapes
        .chain(drawing.images.iter().map(|i| i.bbox))
        .fold(NOTHING, join);
    let part = [
        all[0].max(0.0),
        all[1].max(0.0),
        all[2].min(width),
        all[3].min(height),
    ];
    (part[2] > part[0] && part[3] > part[1]).then_some(part)
}

/// The box of the lines of a group, with their paragraphs as they are set
/// within it.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn boxed(
    group: &Group,
    lines: &[Line],
    (page_width, page_height): (f64, f64),
    source: Source,
    dropped: &mut String,
) -> Option<TextBox> {
    let mut held: Vec<Line> = group
        .lines
        .iter()
        .filter_map(|&i| lines.get(i))
        .cloned()
        .collect();
    held.sort_by_key(|l| l.order);
    // Pieces level with each other, a title and its page number, are one line.
    held = rows(held)
        .into_iter()
        .filter_map(|row| tabbed(row, source.chars, dropped))
        .collect();
    let [left, _, right, _] = group.bbox;
    // Markers stay text: a box is no place for a list's numbering. Only
    // prose is left to wrap; other lines were ended where they are on
    // purpose, and are set one by one as drawn.
    let column = Column { left, right };
    let full = held
        .iter()
        .filter(|l| l.x1 - l.x0 >= 0.85 * (right - left))
        .count();
    let size_of = if held.len() >= 4 && full * 4 >= held.len() * 3 {
        held.len()
    } else {
        1
    };
    let paras: Vec<_> = held
        .chunks(size_of.max(1))
        .flat_map(|run| paragraphs(run, source, column, false, dropped))
        .collect();
    let top = paras.first()?.top;
    let bottom = paras.iter().fold(top, |m, p| m.max(p.bottom));
    let size = paras.iter().fold(0.0f64, |m, p| m.max(p.size));
    let align = paras.first()?.p.align;
    let justified = paras.iter().any(|p| p.p.align == Align::Justify);
    // A box that never wraps has no edge for a tab stop to be measured by.
    let wraps = paras.iter().any(|p| p.lines > 1 || !p.p.tabs.is_empty());
    let pitch = paras
        .iter()
        .filter_map(|p| p.p.pitch)
        .fold(1.2 * size, f64::max);
    let inside: Vec<Paragraph> = blocks(paras, top)
        .into_iter()
        .filter_map(|b| match b {
            Block::Paragraph(p) => Some(p),
            Block::Table(_) => None,
        })
        .collect();
    // Room for a wider font. A lone line is to stay one whatever the font,
    // and not every program obeys a box that says so; justified text takes
    // its width from the box.
    let spare = if !wraps {
        0.25 * (right - left) + size
    } else if justified {
        0.0
    } else {
        0.06 * (right - left) + 1.0
    };
    let slack = spare.min((page_width - (right - left)).max(0.0));
    let x = match align {
        Align::Center => left - slack / 2.0,
        Align::End => left - slack,
        Align::Start | Align::Justify => left,
    };
    let width = (right - left + slack).max(1.0);
    Some(TextBox {
        x: x.min(page_width - width).max(0.0),
        y: top,
        width,
        // Not every program shows what runs out of a box, and lines that
        // wrap in a wider font make it taller: room to the page's foot.
        height: if wraps {
            (1.25 * (bottom - top) + pitch).min((page_height - top).max(bottom - top))
        } else {
            bottom - top + 0.3 * size
        }
        .max(1.0),
        turn: 0.0,
        wraps,
        paragraphs: inside,
    })
}

/// Lay the page out as it is: its drawing behind, and a box for each group
/// of lines, all on one small paragraph.
pub(super) fn lay_out(sheet: &mut Sheet, drawing: &Drawing, lines: &[Line], source: Source) {
    let page = (sheet.width, sheet.height);
    // A scan's picture would show its words a second time.
    if let Some(part) = drawn_part(drawing, page).filter(|_| !sheet.scan) {
        #[allow(clippy::arithmetic_side_effects)] // f64 only
        let whole = area(part) >= 0.9 * page.0 * page.1;
        let part = if whole {
            [0.0, 0.0, page.0, page.1]
        } else {
            part
        };
        let (width, height) = sheet.size(part);
        if let Some(picture) = sheet.region(part, false) {
            sheet.out.page.behind.push(Placed {
                picture,
                width,
                height,
                float: Some(Float {
                    x: part[0],
                    y: part[1],
                    wrap: Wrap::Behind,
                }),
            });
        }
    }
    let content: Vec<Inline> = groups(lines, source.chars)
        .iter()
        .filter_map(|g| boxed(g, lines, page, source, &mut sheet.dropped))
        .map(Inline::Box)
        .collect();
    sheet.out.page.fixed = true;
    sheet.out.page.zones = vec![Zone {
        columns: vec![Col {
            left: sheet.out.page.left,
            right: sheet.out.page.right,
            items: vec![Item::Para(Box::new(Para {
                p: Paragraph {
                    pitch: Some(1.0),
                    content,
                    ..Paragraph::default()
                },
                bottom: 1.0,
                ..Para::default()
            }))],
        }],
    }];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_flows_and_free_layouts_are_fixed() {
        let letter = Signs {
            chars: 2000,
            covered: 30,
            columns: 1,
            changes: 2,
            angles: 1,
            scattered: 3,
            ..Signs::default()
        };
        assert!(!fixed(&letter));
        // Two even columns, as a paper has.
        assert!(!fixed(&Signs {
            columns: 2,
            uneven: true,
            ..letter
        }));
        for free in [
            Signs {
                chars: 60,
                covered: 40,
                ..letter
            },
            Signs {
                overlaps: 1,
                ..letter
            },
            Signs {
                chars: 100,
                painted: 40,
                ..letter
            },
            Signs {
                columns: 3,
                uneven: true,
                ..letter
            },
            Signs {
                changes: 5,
                ..letter
            },
            Signs {
                angles: 3,
                ..letter
            },
            Signs {
                scattered: 9,
                ..letter
            },
            Signs {
                straddled: 1,
                ..letter
            },
            Signs {
                painted: 30,
                groups: 6,
                ..letter
            },
            Signs {
                chars: 300,
                body: 24.0,
                wide: true,
                ..letter
            },
        ] {
            assert!(fixed(&free), "{free:?}");
        }
    }
}
