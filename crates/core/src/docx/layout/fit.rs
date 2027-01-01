//! How high a page of flowing text will come out, so that one about to run
//! over can be set closer, or laid out as it is.

use super::super::model::{Block, Inline, Paragraph, Table, Wrap};
use super::flow::{Col, Item, Zone};
use super::page::Analysed;

/// A character's width in font sizes: a fair mean for Latin text, and the
/// whole size for Chinese and Japanese.
const NARROW: f64 = 0.5;

/// About how many font sizes wide a character is: none for a mark set on
/// the letter before it.
fn ems(c: char) -> f64 {
    match c {
        '\u{300}'..='\u{36f}'
        | '\u{591}'..='\u{5c7}'
        | '\u{64b}'..='\u{65f}'
        | '\u{93a}'..='\u{94f}'
        | '\u{bbe}'..='\u{bcd}'
        | '\u{e31}'
        | '\u{e34}'..='\u{e3a}'
        | '\u{e47}'..='\u{e4e}' => 0.0,
        '\u{2e80}'.. => 1.0,
        _ => NARROW,
    }
}

/// A page's height, as what is space between its blocks and what is not.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Height {
    pub spaces: f64,
    pub lines: f64,
}

impl Height {
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub fn total(self) -> f64 {
        self.spaces + self.lines
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn add(&mut self, other: Height) {
        self.spaces += other.spaces;
        self.lines += other.lines;
    }
}

/// The height of `p` set `width` wide, where its own text took `own` lines:
/// no fewer, and more when a wider font would need them.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
fn paragraph(p: &Paragraph, width: f64, own: usize) -> f64 {
    let room = (width - p.indent - p.indent_end).max(1.0);
    let (mut lines, mut across, mut size, mut picture) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let wrapped = |across: f64| (across / room - 0.05).ceil().max(1.0);
    for inline in &p.content {
        match inline {
            Inline::Text { text, style, .. } => {
                size = size.max(style.size);
                let ems: f64 = text.chars().map(ems).sum();
                across += ems * style.size * style.scale;
            }
            Inline::LineBreak => {
                lines += wrapped(across);
                across = 0.0;
            }
            Inline::Picture(placed) if placed.float.is_none() => {
                across += placed.width;
                picture = picture.max(placed.height);
            }
            _ => {}
        }
    }
    lines += wrapped(across);
    let pitch = p.pitch.unwrap_or(1.2 * size.max(1.0));
    #[allow(clippy::cast_precision_loss)] // a paragraph's lines
    let lines = lines.max(own as f64);
    // A picture makes its line as high as itself.
    (lines - 1.0) * pitch + pitch.max(picture)
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn table(t: &Table) -> f64 {
    t.rows
        .iter()
        .map(|row| {
            row.cells
                .iter()
                .filter(|c| c.row_span <= 1)
                .map(|cell| {
                    let width: f64 = t
                        .widths
                        .iter()
                        .skip(cell.column)
                        .take(cell.column_span.max(1))
                        .sum();
                    cell.blocks
                        .iter()
                        .map(|b| match b {
                            Block::Paragraph(p) => p.before + paragraph(p, width, 0),
                            Block::Table(inner) => inner.before + table(inner),
                        })
                        .sum::<f64>()
                })
                .fold(row.height, f64::max)
        })
        .sum()
}

/// A column from `above` down, its blocks spaced as they were drawn.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn column(col: &Col, mut above: f64) -> Height {
    let mut out = Height::default();
    let mut over = 0.0f64;
    for item in &col.items {
        let gap = item.top() - above - over;
        out.spaces += gap.max(0.0);
        over = (-gap).max(0.0);
        above = item.bottom();
        out.lines += match item {
            Item::Para(p) => paragraph(&p.p, col.right - col.left, p.lines),
            Item::Table { table: t, .. } => table(t),
        };
    }
    out
}

/// The height of the zones of a page from its first block down.
pub(super) fn height(zones: &[Zone]) -> Height {
    let mut out = Height::default();
    let mut above = top(zones);
    for zone in zones {
        let items = || zone.columns.iter().flat_map(|c| &c.items);
        let tallest = zone
            .columns
            .iter()
            .map(|c| column(c, above))
            .max_by(|a, b| a.total().total_cmp(&b.total()));
        out.add(tallest.unwrap_or_default());
        let low = items().fold(f64::NEG_INFINITY, |m, i| m.max(i.bottom()));
        if low.is_finite() {
            above = low;
        }
    }
    out
}

/// Where the first block of a page begins.
pub(super) fn top(zones: &[Zone]) -> f64 {
    let top = zones
        .iter()
        .flat_map(|z| &z.columns)
        .flat_map(|c| &c.items)
        .fold(f64::INFINITY, |m, i| m.min(i.top()));
    if top.is_finite() { top } else { 0.0 }
}

/// Whether the zones hold things set beside each other as a design does: a
/// table with no lines of two wide columns or more (not labels before their
/// text), or two pictures for text to go round.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn designed(zones: &[Zone]) -> bool {
    let items = || zones.iter().flat_map(|z| &z.columns).flat_map(|c| &c.items);
    let side_by_side = items().any(|i| match i {
        Item::Table { table, .. } => {
            let across: f64 = table.widths.iter().sum();
            let wide = table.widths.iter().filter(|&&w| w >= 0.25 * across);
            wide.count() >= 2
                && table
                    .rows
                    .iter()
                    .flat_map(|r| &r.cells)
                    .all(|c| c.borders.iter().all(Option::is_none))
        }
        Item::Para(_) => false,
    });
    let floating = items()
        .filter_map(|i| match i {
            Item::Para(p) => Some(&p.p.content),
            Item::Table { .. } => None,
        })
        .flatten()
        .filter(|c| {
            matches!(c, Inline::Picture(p)
                if p.float.is_some_and(|f| f.wrap != Wrap::Behind))
        })
        .count();
    side_by_side || floating >= 2
}

/// By how much to scale the spaces, then the line heights and rows, for a
/// page of height `page` to fit `room`: lines give up no more than 8%.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn closer(page: Height, room: f64) -> (f64, f64) {
    // Some room to spare, for a font with taller lines.
    let need = page.total() - 0.94 * room;
    if need <= 0.0 || room <= 0.0 {
        return (1.0, 1.0);
    }
    let spaces = (1.0 - need / page.spaces.max(1.0)).max(0.5);
    let left = need - page.spaces * (1.0 - spaces);
    let lines = (1.0 - left / page.lines.max(1.0)).clamp(0.92, 1.0);
    (spaces, lines)
}

impl Analysed {
    /// Whether this page of flowing text would run over onto another, by
    /// little when it was designed and by much when it is plain, so that it
    /// had better be laid out as it is.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub fn spills(&self) -> bool {
        let page = &self.page;
        if page.fixed || page.vertical || page.zones.is_empty() {
            return false;
        }
        let foot = if page.foot.is_empty() { 18.0 } else { 45.0 };
        let room = page.height - top(&page.zones).max(18.0) - foot;
        // Closer spacing can't make up a large excess, whatever the page.
        let design = self.painted >= 10 || designed(&page.zones);
        let most = if design { 1.03 } else { 1.15 };
        height(&page.zones).total() > most * room
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_give_way_before_lines_and_lines_only_so_far() {
        let page = |spaces, lines| Height { spaces, lines };
        assert_eq!(closer(page(100.0, 500.0), 700.0), (1.0, 1.0));
        let (spaces, lines) = closer(page(200.0, 500.0), 700.0);
        assert!(
            spaces < 1.0 && (lines - 1.0).abs() < 1e-9,
            "{spaces} {lines}"
        );
        assert_eq!(closer(page(10.0, 900.0), 700.0), (0.5, 0.92));
    }
}
