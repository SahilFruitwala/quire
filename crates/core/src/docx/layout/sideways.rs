//! Text turned on an upright page (step 7), in text boxes.

use crate::text::{TextChar, TextPage};

use super::super::model::{Inline, Link, TextBox};
use super::chars::{Atom, Ch, Line};
use super::fonts::Face;
use super::index::{Box4, NOTHING, join};
use super::page::Sheet;
use super::paragraph::Column;
use super::runs::Source;
use super::tables::{blocks, inside};

/// Most text boxes of a page; turned text past that stays in the flow.
const MAX_BOXES: usize = 500;

/// The turned lines of one text block, with their direction.
pub(super) struct Turned {
    dir: (f64, f64),
    block: usize,
    lines: Vec<Line>,
}

impl Turned {
    pub fn without(mut self, chars: &[Ch], gone: &[bool]) -> Turned {
        self.lines = super::page::without(self.lines, chars, gone);
        self
    }
}

/// Take the turned lines out of the upright ones.
pub(super) fn split(text: &TextPage, lines: Vec<Line>) -> (Vec<Line>, Vec<Turned>) {
    let dirs: Vec<(f64, f64)> = text.lines().map(|l| l.dir).collect();
    let mut upright = Vec::with_capacity(lines.len());
    let mut turned: Vec<Turned> = Vec::new();
    for line in lines {
        let dir = dirs.get(line.order).copied().unwrap_or((1.0, 0.0));
        // Within about three degrees of level.
        if dir.0 >= 0.9986 {
            upright.push(line);
            continue;
        }
        let full = turned.len() >= MAX_BOXES;
        match turned.last_mut() {
            Some(t) if t.block == line.block && t.dir == dir => t.lines.push(line),
            _ if full => upright.push(line),
            _ => turned.push(Turned {
                dir,
                block: line.block,
                lines: vec![line],
            }),
        }
    }
    (upright, turned)
}

/// Lay out each turned block in its own frame, level, and put it in a text
/// box turned about its centre.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn boxes(
    sheet: &mut Sheet,
    turned: Vec<Turned>,
    text: &TextPage,
    chars: &mut [Ch],
    faces: &[Face],
    links: &[(Box4, Link)],
) {
    if turned.is_empty() {
        return;
    }
    let all: Vec<&TextChar> = text.lines().flat_map(|l| &l.chars).collect();
    let edges = Column {
        left: sheet.out.page.left,
        right: sheet.out.page.right,
    };
    for t in turned {
        let (dx, dy) = t.dir;
        let level = |(x, y): (f64, f64)| (x * dx + y * dy, y * dx - x * dy);
        let mut lines = Vec::new();
        let mut area = NOTHING;
        for line in t.lines {
            for atom in &line.atoms {
                if let Atom::Ch(i) = atom
                    && let (Some(c), Some(t)) = (chars.get_mut(*i), all.get(*i))
                {
                    c.b = t.quad.iter().fold(NOTHING, |b, &p| {
                        let (u, v) = level(p);
                        join(b, [u, v, u, v])
                    });
                    c.base = level(t.origin).1;
                }
            }
            if let Some(new) = Line::new(line.atoms, chars, line.block, line.order) {
                area = join(area, new.bbox());
                lines.push(new);
            }
        }
        if lines.is_empty() {
            continue;
        }
        let source = Source {
            chars,
            faces,
            links,
        };
        let paras = inside(&lines, source, area, [0.0; 4], &mut sheet.dropped);
        let wraps = paras.iter().any(|p| p.lines > 1);
        let paragraphs = blocks(paras, area[1])
            .into_iter()
            .filter_map(|b| match b {
                super::super::model::Block::Paragraph(p) => Some(p),
                super::super::model::Block::Table(_) => None,
            })
            .collect();
        let (u, v) = (
            f64::midpoint(area[0], area[2]),
            f64::midpoint(area[1], area[3]),
        );
        let centre = (u * dx - v * dy, u * dy + v * dx);
        // A little room, so that another font's letters don't wrap.
        let (width, height) = ((area[2] - area[0]) * 1.05 + 4.0, area[3] - area[1] + 2.0);
        let boxed = TextBox {
            x: centre.0 - width / 2.0,
            y: centre.1 - height / 2.0,
            width,
            height,
            turn: dy.atan2(dx).to_degrees().rem_euclid(360.0),
            wraps,
            paragraphs,
        };
        super::anchor::put(
            &mut sheet.out.page.zones,
            edges,
            boxed.y,
            Inline::Box(boxed),
        );
    }
}
