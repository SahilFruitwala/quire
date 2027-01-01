//! Pages into sections (steps 14 to 16): page setup, columns, page breaks,
//! joins across them, headers, footers and bookmarks.

use std::collections::HashSet;

use super::super::model::{
    Align, Block, Column, Furniture, Inline, NumberFormat, PageNumbers, Paragraph, Section, Table,
};
use super::fit;
use super::flow::{Col, Item, Zone};
use super::furniture::{Furnished, Running};
use super::join::join;
use super::page::Page;
use super::paragraph::Para;

/// The narrowest margin.
const MARGIN: f64 = 18.0;

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn closer(p: &mut Paragraph, (space, line): (f64, f64)) {
    p.before *= space;
    p.after *= space;
    p.pitch = p.pitch.map(|v| v * line);
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn closer_table(table: &mut Table, by: (f64, f64)) {
    table.before *= by.0;
    for row in &mut table.rows {
        row.height *= by.1;
        for block in row.cells.iter_mut().flat_map(|c| &mut c.blocks) {
            if let Block::Paragraph(p) = block {
                closer(p, by);
            }
        }
    }
}

/// The signatures of the header and footer of odd and even pages.
type Signs = [Option<(String, String)>; 2];

/// Pages that share a page setup.
struct Group {
    from: usize,
    to: usize,
    signs: Signs,
    number: Option<(i64, NumberFormat)>,
}

fn sign(f: &Furnished) -> (String, String) {
    (f.head.sign.clone(), f.foot.sign.clone())
}

#[allow(clippy::arithmetic_side_effects)] // f64 and page counts
fn group(pages: &[Page], furnished: &[Furnished]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for (i, (page, f)) in pages.iter().zip(furnished).enumerate() {
        let parity = i % 2;
        let own = sign(f);
        let fits = out.last().is_some_and(|g| {
            let Some(first) = pages.get(g.from) else {
                return false;
            };
            let same = (first.width - page.width).abs() <= 1.0
                && (first.height - page.height).abs() <= 1.0
                && first.vertical == page.vertical;
            let numbered = match (g.number, f.number) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
            let signed = match g.signs.get(parity) {
                Some(Some(s)) => *s == own,
                // The first page of its parity: another header than the
                // other side's only when that goes on.
                _ => match g.signs.get(1 - parity) {
                    Some(Some(other)) => {
                        *other == own
                            || furnished.get(i + 2).map(sign) == Some(own.clone())
                                && furnished.get(i + 1).map(sign) == Some(other.clone())
                    }
                    _ => true,
                },
            };
            same && numbered && signed
        });
        if !fits {
            out.push(Group {
                from: i,
                to: i,
                signs: Signs::default(),
                number: None,
            });
        }
        if let Some(g) = out.last_mut() {
            g.to = i + 1;
            g.number = g.number.or(f.number);
            if let Some(s) = g.signs.get_mut(parity) {
                s.get_or_insert(own);
            }
        }
    }
    out
}

/// A section's page setup, without columns and blocks.
#[derive(Clone, Copy)]
struct Setup {
    width: f64,
    height: f64,
    /// Left, top, right and bottom, in the frame of the pages.
    margins: [f64; 4],
    header_at: f64,
    footer_at: f64,
    vertical: bool,
    numbering: Option<PageNumbers>,
}

/// The height Word gives a header's or footer's paragraphs.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn height_of(paragraphs: &[Paragraph]) -> f64 {
    paragraphs
        .iter()
        .map(|p| p.before + p.pitch.unwrap_or(14.0))
        .sum()
}

#[allow(clippy::arithmetic_side_effects)] // f64 and page counts
fn setup(group: &Group, pages: &[Page], furnished: &[Furnished], page_breaks: bool) -> Setup {
    let mine = pages.get(group.from..group.to).unwrap_or_default();
    let (width, height, vertical) = mine
        .first()
        .map_or((612.0, 792.0, false), |p| (p.width, p.height, p.vertical));
    let mut low = [f64::INFINITY; 4];
    // Boxes stand where they are whatever the margins.
    for page in mine.iter().filter(|p| !p.zones.is_empty() && !p.fixed) {
        let items = || {
            page.zones
                .iter()
                .flat_map(|z| &z.columns)
                .flat_map(|c| &c.items)
        };
        let top = items().fold(f64::INFINITY, |m, i| m.min(i.top()));
        let bottom = items().fold(f64::NEG_INFINITY, |m, i| m.max(i.bottom()));
        for (l, v) in low
            .iter_mut()
            .zip([page.left, top, width - page.right, height - bottom])
        {
            if v.is_finite() {
                *l = l.min(v);
            }
        }
    }
    let clean = |v: f64, side: f64| {
        let v = if v.is_finite() {
            v
        } else {
            72.0f64.min(side / 4.0)
        };
        v.clamp(MARGIN.min(side / 4.0), 0.45 * side)
    };
    let mine_furnished = furnished.get(group.from..group.to).unwrap_or_default();
    // With a break at each page's end, a lower bottom margin costs nothing
    // and keeps a page with taller text from running over. Without, it stays
    // a little generous for another font's lines.
    let bottom = if page_breaks {
        mine_furnished
            .iter()
            .filter_map(|f| Some(f.foot.at? + height_of(&f.foot.paragraphs)))
            .fold(MARGIN, f64::max)
    } else {
        low[3] - 12.0
    };
    let margins = [
        clean(low[0], width),
        clean(low[1], height),
        clean(low[2], width),
        clean(bottom, height),
    ];
    let at = |foot: bool| {
        mine_furnished
            .iter()
            .filter_map(|f| if foot { f.foot.at } else { f.head.at })
            .fold(f64::INFINITY, f64::min)
    };
    let edge = |v: f64| {
        if v.is_finite() {
            v.clamp(0.0, 0.3 * height)
        } else {
            36.0f64.min(height / 8.0)
        }
    };
    let numbering = group.number.and_then(|(offset, format)| {
        let first = i64::try_from(group.from).unwrap_or(0);
        let start = u32::try_from(first.saturating_add(offset)).ok()?;
        (i64::from(start) != first + 1 || format != NumberFormat::Decimal)
            .then_some(PageNumbers { start, format })
    });
    Setup {
        width,
        height,
        margins,
        header_at: edge(at(false)),
        footer_at: edge(at(true)),
        vertical,
        numbering,
    }
}

/// Header and footer paragraphs hold text, tabs, numbers and pictures.
fn copy(p: &Paragraph) -> Paragraph {
    let content = p
        .content
        .iter()
        .filter_map(|i| {
            Some(match i {
                Inline::Text { text, style, link } => Inline::Text {
                    text: text.clone(),
                    style: *style,
                    link: link.clone(),
                },
                Inline::Tab => Inline::Tab,
                Inline::LineBreak => Inline::LineBreak,
                Inline::PageNumber(s) => Inline::PageNumber(*s),
                Inline::Picture(p) => Inline::Picture(*p),
                Inline::ColumnBreak | Inline::Box(_) => return None,
            })
        })
        .collect();
    Paragraph {
        align: p.align,
        indent: p.indent,
        indent_end: p.indent_end,
        first_line: p.first_line,
        pitch: p.pitch,
        tabs: p.tabs.clone(),
        rtl: p.rtl,
        shade: p.shade,
        rule_above: p.rule_above,
        rule_below: p.rule_below,
        content,
        ..Paragraph::default()
    }
}

/// The header (or footer) of the group's odd pages, and of its even ones
/// when that differs.
fn furniture(
    group: &Group,
    furnished: &[Furnished],
    foot: bool,
    setup: &Setup,
    lefts: &[f64],
) -> Furniture {
    let pick = |parity: usize| -> Option<(usize, &Running)> {
        (group.from..group.to)
            .filter(|i| i % 2 == parity)
            .find_map(|i| {
                let f = furnished.get(i)?;
                Some((i, if foot { &f.foot } else { &f.head }))
            })
    };
    let blocks = |(page, running): (usize, &Running)| -> Vec<Block> {
        #[allow(clippy::arithmetic_side_effects)] // f64 only
        let delta = lefts.get(page).map_or(0.0, |l| l - setup.margins[0]);
        running
            .paragraphs
            .iter()
            .map(|p| {
                let mut p = copy(p);
                shift(&mut p, delta.max(0.0), 0.0);
                Block::Paragraph(p)
            })
            .collect()
    };
    let (odd, even) = (pick(0), pick(1));
    let differ = match (odd, even) {
        (Some(a), Some(b)) => a.1.sign != b.1.sign,
        _ => false,
    };
    Furniture {
        usual: odd.or(even).map(blocks).unwrap_or_default(),
        even: even.filter(|_| differ).map(blocks),
    }
}

/// Move a paragraph from the edges it was measured from to Word's: `left`
/// and `right` are how much further out those are.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn shift(p: &mut Paragraph, left: f64, right: f64) {
    let (start, end) = if p.rtl { (right, left) } else { (left, right) };
    p.indent += start;
    if p.align != Align::Start {
        p.indent_end += end;
    }
    for tab in &mut p.tabs {
        tab.at += left;
    }
}

/// The sections being written.
struct Writing<'a> {
    out: Vec<Section>,
    setup: Setup,
    furniture: (Furniture, Furniture),
    /// The bookmarks links lead to.
    used: &'a HashSet<String>,
    page_breaks: bool,
    /// The paragraph last written may go on in the next one.
    open: Option<f64>,
    /// The page last written was laid out as it is.
    after_fixed: bool,
    /// By how much the spaces and the lines of the page being written are
    /// scaled, for it to fit.
    closer: (f64, f64),
}

/// What is to be done with the next block of a page.
#[derive(Default)]
struct Start {
    break_page: bool,
    bookmark: Option<String>,
    behind: Vec<Inline>,
    column: bool,
}

impl Start {
    fn pending(&self) -> bool {
        self.break_page || self.bookmark.is_some() || !self.behind.is_empty() || self.column
    }

    fn apply(&mut self, p: &mut Paragraph) {
        p.page_break |= std::mem::take(&mut self.break_page);
        p.bookmarks.extend(self.bookmark.take());
        if std::mem::take(&mut self.column) {
            p.content.insert(0, Inline::ColumnBreak);
        }
        p.content.splice(0..0, self.behind.drain(..));
    }

    /// A paragraph that only carries what is pending.
    fn carrier(&mut self, out: &mut Vec<Block>) {
        if self.pending() {
            let mut p = Paragraph {
                pitch: Some(1.0),
                ..Paragraph::default()
            };
            self.apply(&mut p);
            out.push(Block::Paragraph(p));
        }
    }
}

impl Writing<'_> {
    fn begin(&mut self, columns: Vec<Column>, new_page: bool) {
        let s = self.setup;
        let [l, t, r, b] = s.margins;
        // A vertical page was read a quarter turned.
        let (width, height, margins) = if s.vertical {
            (s.height, s.width, [b, l, t, r])
        } else {
            (s.width, s.height, [l, t, r, b])
        };
        let again = |f: &Furniture| Furniture {
            usual: f.usual.iter().map(copy_block).collect(),
            even: f.even.as_ref().map(|e| e.iter().map(copy_block).collect()),
        };
        self.out.push(Section {
            new_page,
            width,
            height,
            margins,
            header_at: s.header_at,
            footer_at: s.footer_at,
            columns,
            vertical: s.vertical,
            header: again(&self.furniture.0),
            footer: again(&self.furniture.1),
            numbering: s.numbering,
            blocks: Vec::new(),
        });
    }

    /// Append a column's items to the last section. `edges` are how far
    /// out Word's column reaches past the column's own; `above` is where the
    /// space before the first starts.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn items(
        &mut self,
        col: Col,
        (left, right): (f64, f64),
        mut above: f64,
        start: &mut Start,
        joins: bool,
    ) {
        let Some(section) = self.out.last_mut() else {
            return;
        };
        let mut joins = joins;
        // How far what was written reaches past its place, taken back from
        // the next space.
        let mut over = 0.0f64;
        for item in col.items {
            let gap = item.top() - above - over;
            let before = gap.clamp(0.0, self.setup.height);
            over = (-gap).clamp(0.0, self.setup.height);
            above = item.bottom();
            match item {
                Item::Para(para) => {
                    let Para {
                        mut p,
                        size,
                        open_end,
                        starts_lower,
                        ..
                    } = *para;
                    p.before = before;
                    shift(&mut p, left, right);
                    if self.closer != (1.0, 1.0) {
                        closer(&mut p, self.closer);
                    }
                    let goes_on = std::mem::take(&mut joins)
                        && self.open.is_some_and(|s| (s - size).abs() < 0.5)
                        && starts_lower
                        && p.heading.is_none()
                        && p.list.is_none();
                    self.open = open_end.then_some(size).filter(|_| p.heading.is_none());
                    if goes_on && let Some(Block::Paragraph(last)) = section.blocks.last_mut() {
                        start.break_page = false;
                        last.bookmarks.extend(start.bookmark.take());
                        join(
                            last,
                            p,
                            std::mem::take(&mut start.column),
                            &mut start.behind,
                        );
                        continue;
                    }
                    start.apply(&mut p);
                    section.blocks.push(Block::Paragraph(p));
                }
                Item::Table {
                    mut table,
                    left: at,
                    ..
                } => {
                    joins = false;
                    self.open = None;
                    start.carrier(&mut section.blocks);
                    table.before = before;
                    table.indent = (at - col.left + left).clamp(0.0, 1584.0);
                    if self.closer != (1.0, 1.0) {
                        closer_table(&mut table, self.closer);
                    }
                    section.blocks.push(Block::Table(table));
                }
            }
        }
    }

    /// Add one page.
    #[allow(clippy::arithmetic_side_effects)] // f64 and column counts
    fn page(&mut self, page: Page, number: usize, first: bool) {
        let [margin_left, margin_top, margin_right, _] = self.setup.margins;
        let end = self.setup.width - margin_right;
        let name = format!("page_{}", number.saturating_add(1));
        // A page of boxes keeps to itself.
        let apart = page.fixed || self.after_fixed;
        self.after_fixed = page.fixed;
        if apart {
            self.open = None;
        }
        let mut start = Start {
            break_page: (self.page_breaks || apart) && !first,
            bookmark: self.used.contains(&name).then_some(name),
            behind: page.behind.into_iter().map(Inline::Picture).collect(),
            column: false,
        };
        let mut zones = page.zones;
        if zones.is_empty() && (self.page_breaks || start.pending()) {
            zones.push(Zone {
                columns: vec![Col {
                    left: page.left,
                    right: page.right,
                    items: Vec::new(),
                }],
            });
        }
        let empty_page = zones
            .iter()
            .all(|z| z.columns.iter().all(|c| c.items.is_empty()));
        let room = self.setup.height - margin_top - self.setup.margins[3];
        self.closer = if self.page_breaks {
            // Text below the top margin starts that much further down.
            let lead = (fit::top(&zones) - margin_top).max(0.0);
            fit::closer(fit::height(&zones), room - lead)
        } else {
            (1.0, 1.0)
        };
        let mut bottom = margin_top;
        let mut new_page = first;
        for (z, zone) in zones.into_iter().enumerate() {
            let many = zone.columns.len() > 1;
            let lows = || zone.columns.iter().flat_map(|c| &c.items);
            let low = lows().fold(f64::NEG_INFINITY, |m, i| m.max(i.bottom()));
            let above = if z == 0 && !self.page_breaks && !first {
                lows().fold(f64::INFINITY, |m, i| m.min(i.top()))
            } else {
                bottom
            };
            let columns = if many {
                widths(&zone.columns, margin_left, end)
            } else {
                Vec::new()
            };
            let continues = !first || z > 0;
            if !continues || many || self.out.last().is_none_or(|s| !s.columns.is_empty()) {
                // A page that begins a section needs no break of its own.
                new_page = new_page || (z == 0 && start.break_page);
                start.break_page = false;
                self.begin(columns, std::mem::take(&mut new_page));
            }
            let count = zone.columns.len();
            for (k, col) in zone.columns.into_iter().enumerate() {
                let left = if k == 0 { col.left - margin_left } else { 0.0 };
                let right = if k + 1 == count { end - col.right } else { 0.0 };
                start.column = k > 0;
                let joins = k > 0 || (z == 0 && !self.page_breaks);
                let empty = col.items.is_empty();
                self.items(
                    col,
                    (left.max(0.0), right.max(0.0)),
                    above,
                    &mut start,
                    joins,
                );
                if empty
                    && (start.column || empty_page)
                    && let Some(section) = self.out.last_mut()
                {
                    start.carrier(&mut section.blocks);
                    if empty_page && section.blocks.is_empty() {
                        section.blocks.push(Block::Paragraph(Paragraph {
                            pitch: Some(1.0),
                            ..Paragraph::default()
                        }));
                    }
                }
            }
            if low.is_finite() {
                bottom = low;
            }
        }
        if let Some(section) = self.out.last_mut() {
            start.column = false;
            start.carrier(&mut section.blocks);
        }
    }
}

fn copy_block(b: &Block) -> Block {
    match b {
        Block::Paragraph(p) => Block::Paragraph(copy(p)),
        // Headers and footers hold paragraphs only.
        Block::Table(_) => Block::Paragraph(Paragraph::default()),
    }
}

/// The widths of the columns as Word lays them between `left` and `end`.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn widths(columns: &[Col], left: f64, end: f64) -> Vec<Column> {
    let starts: Vec<f64> = columns
        .iter()
        .enumerate()
        .map(|(k, c)| if k == 0 { left } else { c.left })
        .collect();
    columns
        .iter()
        .enumerate()
        .map(|(k, c)| {
            let from = starts.get(k).copied().unwrap_or(left);
            let next = starts.get(k + 1).copied();
            let width = (next.map_or(end, |_| c.right) - from).max(10.0);
            Column {
                width,
                gap: next.map_or(0.0, |n| (n - from - width).max(0.0)),
            }
        })
        .collect()
}

/// Make the sections of the pages. `used` names the bookmarks links lead
/// to.
pub(super) fn sections(
    pages: Vec<Page>,
    furnished: &[Furnished],
    page_breaks: bool,
    used: &HashSet<String>,
) -> Vec<Section> {
    let groups = group(&pages, furnished);
    let lefts: Vec<f64> = pages.iter().map(|p| p.left).collect();
    let setups: Vec<Setup> = groups
        .iter()
        .map(|g| setup(g, &pages, furnished, page_breaks))
        .collect();
    let mut writing = Writing {
        out: Vec::new(),
        setup: Setup {
            width: 612.0,
            height: 792.0,
            margins: [72.0; 4],
            header_at: 36.0,
            footer_at: 36.0,
            vertical: false,
            numbering: None,
        },
        furniture: (Furniture::default(), Furniture::default()),
        used,
        page_breaks,
        open: None,
        after_fixed: false,
        closer: (1.0, 1.0),
    };
    let mut pages = pages.into_iter().enumerate();
    for (group, setup) in groups.iter().zip(setups) {
        writing.setup = setup;
        writing.furniture = (
            furniture(group, furnished, false, &setup, &lefts),
            furniture(group, furnished, true, &setup, &lefts),
        );
        writing.open = None;
        for (number, page) in pages.by_ref().take(group.to.saturating_sub(group.from)) {
            writing.page(page, number, number == group.from);
        }
    }
    if writing.out.is_empty() {
        writing.begin(Vec::new(), true);
    }
    writing.out
}
