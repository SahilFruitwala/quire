//! Where in an image there may be barcodes.
//!
//! Running `rxing`'s decoders over text costs far more than anything done
//! here, so the image is looked at once, in cells of 8 × 8 pixels, and only
//! places that look like a code are decoded.

use std::num::NonZeroUsize;

/// Pixels below this are dark in the blob search.
pub(super) const DARK: u8 = 128;
const CELL: usize = 8;
const PIXELS: u16 = 64;
/// Least difference between the darkest and lightest pixel around a cell
/// for it to be split into dark and light.
const MIN_CONTRAST: u8 = 48;
/// The most the noise of a scan raises that to; codes in print are well
/// over it.
const MAX_CONTRAST: u8 = 128;
/// Cells either side of a cell in its window, of 40 × 40 pixels.
const WINDOW: usize = 2;
const WINDOW_PIXELS: u32 = 25 * PIXELS as u32;
/// A window is dark like a code from 33 % to 90 %. Text in 9 point type
/// stays under 31 %.
const DARK_PERCENT: (u32, u32) = (33, 90);
/// Dark and light changes, across and down, a dark window needs to be more
/// than the edge of something filled: a code has about 100 or more.
const BUSY: u32 = 90;
/// Bars: this many times more changes one way than the other (text stays
/// near 1, rarely over 2; bars turned 15° are over 3.5), this many the one
/// way (3 in each line of the window), and this much dark, which the edges
/// of text, lopsided too, aren't.
const BAR_RATIO: u32 = 3;
const BAR_CHANGES: u32 = 120;
const BAR_DARK_PERCENT: u32 = 20;
/// Cells that look like code are one group if no further apart.
const REACH: usize = 4;
/// Cells put around a group, for the edges of the code and its quiet zone.
const PAD: usize = 2;

/// A block of pixels, `x1` and `y1` excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Area {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl Area {
    pub fn is_near(&self, o: &Area, by: usize) -> bool {
        self.x0.abs_diff(o.x0) <= by
            && self.y0.abs_diff(o.y0) <= by
            && self.x1.abs_diff(o.x1) <= by
            && self.y1.abs_diff(o.y1) <= by
    }

    /// Whether 95 % of this area is in `o`.
    pub fn is_mostly_in(&self, o: &Area) -> bool {
        let size = |x0: usize, y0: usize, x1: usize, y1: usize| {
            x1.saturating_sub(x0).saturating_mul(y1.saturating_sub(y0))
        };
        let shared = size(
            self.x0.max(o.x0),
            self.y0.max(o.y0),
            self.x1.min(o.x1),
            self.y1.min(o.y1),
        );
        let whole = size(self.x0, self.y0, self.x1, self.y1);
        shared.saturating_mul(100) >= whole.saturating_mul(95)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Cell {
    /// Has a pixel below [`DARK`].
    low: bool,
    /// The same, until [`Grid::clear_on`] takes it out of the blob search.
    on: bool,
    /// Dark pixels, by the threshold around the cell.
    dark: u16,
    /// Changes between dark and light, along rows and along columns.
    across: u16,
    down: u16,
    /// The window around looks like part of a code; of a linear one.
    seed: bool,
    bars: bool,
}

/// Lines of pixels a linear code is read along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lines {
    Rows,
    Columns,
    Both,
}

/// What the cells of an area add up to.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Totals {
    cells: u32,
    /// Cells with a pixel below [`DARK`].
    low: u32,
    /// Cells with any dark pixel by the threshold around them.
    inked: u32,
    dark: u32,
    across: u32,
    down: u32,
    seeds: u32,
    bars: u32,
}

impl Totals {
    fn add(&mut self, c: &Cell) {
        self.cells = self.cells.saturating_add(1);
        self.low = self.low.saturating_add(u32::from(c.low));
        self.inked = self.inked.saturating_add(u32::from(c.dark > 0));
        self.dark = self.dark.saturating_add(u32::from(c.dark));
        self.across = self.across.saturating_add(u32::from(c.across));
        self.down = self.down.saturating_add(u32::from(c.down));
        self.seeds = self.seeds.saturating_add(u32::from(c.seed));
        self.bars = self.bars.saturating_add(u32::from(c.bars));
    }

    /// How many times more changes there are one way than the other is at
    /// least `tenths` / 10.
    pub fn lopsided(&self, tenths: u32) -> bool {
        let (low, high) = (self.across.min(self.down), self.across.max(self.down));
        high > 0 && high.saturating_mul(10) >= low.saturating_mul(tenths)
    }

    /// Mostly bars: a linear code is the first thing to look for. PDF417,
    /// the most lopsided of the 2D kinds, is under 3.
    pub fn mostly_bars(&self) -> bool {
        self.lopsided(35)
    }

    /// So much mostly bars that no 2D code is likely.
    pub fn only_bars(&self) -> bool {
        self.lopsided(50)
    }

    /// Which lines of the area a linear reader needs: those the bars cross,
    /// when that is clear.
    pub fn lines(&self) -> Lines {
        if self.across >= self.down.saturating_mul(BAR_RATIO) {
            Lines::Rows
        } else if self.down >= self.across.saturating_mul(BAR_RATIO) {
            Lines::Columns
        } else {
            Lines::Both
        }
    }

    /// Enough bar-like cells among those that look like code (the edges
    /// of text give a few), or changes leaning one way as with bars turned
    /// up to 25° or so: a linear code may be there.
    pub fn some_bars(&self) -> bool {
        self.bars > 0 && self.bars.saturating_mul(10) >= self.seeds || self.lopsided(18)
    }

    /// Whether most of what is dark here the fixed threshold misses.
    pub fn mostly_faint(&self) -> bool {
        self.low.saturating_mul(2) < self.inked
    }

    pub fn seeds(&self) -> u32 {
        self.seeds
    }

    /// Whether a blob with these totals is worth decoding: much of it
    /// looks like code, or all of it together does. The second takes codes
    /// whose modules are larger than the window, and tiny ones.
    pub fn worth_decoding(&self) -> bool {
        let cells = self.cells.max(1);
        let pixels = cells.saturating_mul(u32::from(PIXELS));
        let changes = self.across.saturating_add(self.down);
        let dark = self.dark.saturating_mul(100) >= pixels.saturating_mul(28)
            && self.dark.saturating_mul(100) <= pixels.saturating_mul(95)
            // Not a filled box.
            && changes >= cells;
        let bars = self.lopsided(30) && self.across.max(self.down) >= cells.saturating_mul(4);
        dark || bars || (self.seeds >= 2 && self.seeds.saturating_mul(8) >= cells)
    }

    /// Whether what is left of an area that gave a code may hold another.
    pub fn worth_another(&self) -> bool {
        self.inked >= 12
    }

    /// Whether these cells are under an eighth of what was there `before`.
    pub fn is_scrap_of(&self, before: &Totals) -> bool {
        self.inked.saturating_mul(8) < before.inked
    }
}

/// The cells of an image.
pub(super) struct Grid {
    width: usize,
    height: usize,
    columns: NonZeroUsize,
    rows: usize,
    cells: Vec<Cell>,
}

impl Grid {
    /// `pixels` is `width` × `height`, neither 0.
    pub fn new(pixels: &[u8], width: usize, height: usize) -> Grid {
        let columns = NonZeroUsize::new(width.div_ceil(CELL)).unwrap_or(NonZeroUsize::MIN);
        let rows = height.div_ceil(CELL);
        let count = columns.get().saturating_mul(rows);
        let mut grid = Grid {
            width,
            height,
            columns,
            rows,
            cells: vec![Cell::default(); count],
        };
        let (mut low, mut high) = (vec![u8::MAX; count], vec![0u8; count]);
        for (y, row) in pixels.chunks_exact(width.max(1)).enumerate() {
            let start = (y / CELL).saturating_mul(columns.get());
            let low = low.iter_mut().skip(start);
            let high = high.iter_mut().skip(start);
            for ((chunk, low), high) in row.chunks(CELL).zip(low).zip(high) {
                let (mut a, mut b) = (*low, *high);
                for &p in chunk {
                    a = a.min(p);
                    b = b.max(p);
                }
                (*low, *high) = (a, b);
            }
        }
        for (cell, &low) in grid.cells.iter_mut().zip(&low) {
            cell.low = low < DARK;
            cell.on = cell.low;
        }
        let contrast = contrast(&low, &high);
        let around_low = around(&low, columns, u8::min);
        let around_high = around(&high, columns, u8::max);
        for (at, ((cell, &low), &high_here)) in grid
            .cells
            .iter_mut()
            .zip(&around_low)
            .zip(&around_high)
            .enumerate()
        {
            if high_here.saturating_sub(low) < contrast {
                // Flat: the inside of something dark, or paper.
                if high.get(at).is_some_and(|&h| h < DARK) {
                    cell.dark = PIXELS;
                }
                continue;
            }
            let middle = u16::from(low)
                .saturating_add(u16::from(high_here))
                .div_ceil(2);
            let threshold = u8::try_from(middle).unwrap_or(u8::MAX);
            let (x, y) = (at % columns, at / columns);
            count_cell(
                cell,
                pixels,
                width,
                x.saturating_mul(CELL),
                y.saturating_mul(CELL),
                threshold,
            );
        }
        grid.mark();
        grid
    }

    /// Set each cell's `seed` and `bars` from the window around it.
    fn mark(&mut self) {
        let dark = window_sums(&self.cells, self.columns, |c| c.dark);
        let across = window_sums(&self.cells, self.columns, |c| c.across);
        let down = window_sums(&self.cells, self.columns, |c| c.down);
        let sums = dark.iter().zip(&across).zip(&down);
        for (cell, ((&dark, &across), &down)) in self.cells.iter_mut().zip(sums) {
            let (low, high) = (across.min(down), across.max(down));
            let percent = dark.saturating_mul(100);
            cell.bars = high >= BAR_CHANGES
                && high >= low.saturating_mul(BAR_RATIO)
                && percent >= WINDOW_PIXELS.saturating_mul(BAR_DARK_PERCENT);
            let dark = percent >= WINDOW_PIXELS.saturating_mul(DARK_PERCENT.0)
                && percent <= WINDOW_PIXELS.saturating_mul(DARK_PERCENT.1)
                && across.saturating_add(down) >= BUSY;
            cell.seed = dark || cell.bars;
        }
    }

    /// The cells touching `area`, as columns and rows.
    fn span(&self, area: Area) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        (
            (area.x0 / CELL)..area.x1.div_ceil(CELL).min(self.columns.get()),
            (area.y0 / CELL)..area.y1.div_ceil(CELL).min(self.rows),
        )
    }

    pub fn totals(&self, area: Area) -> Totals {
        let mut totals = Totals::default();
        let (columns, rows) = self.span(area);
        for row in self
            .cells
            .chunks_exact(self.columns.get())
            .take(rows.end)
            .skip(rows.start)
        {
            let row = row.get(columns.clone()).unwrap_or_default();
            row.iter().for_each(|c| totals.add(c));
        }
        totals
    }

    /// Forget the cells that `area` touches.
    pub fn clear(&mut self, area: Area) {
        let (columns, rows) = self.span(area);
        for row in self
            .cells
            .chunks_exact_mut(self.columns.get())
            .take(rows.end)
            .skip(rows.start)
        {
            if let Some(row) = row.get_mut(columns.clone()) {
                row.fill(Cell::default());
            }
        }
    }

    /// Leave `area` out of later [`Grid::blobs`].
    pub fn clear_on(&mut self, area: Area) {
        let (columns, rows) = self.span(area);
        for row in self
            .cells
            .chunks_exact_mut(self.columns.get())
            .take(rows.end)
            .skip(rows.start)
        {
            if let Some(row) = row.get_mut(columns.clone()) {
                row.iter_mut().for_each(|c| c.on = false);
            }
        }
    }

    /// The boxes around connected groups of squares of `size` × `size`
    /// cells that have a dark pixel, leaving out those too small, thin or
    /// sparse for a barcode. If `faint`, dark is by the threshold around a
    /// cell instead of [`DARK`].
    pub fn blobs(&self, size: NonZeroUsize, faint: bool) -> Vec<Area> {
        let columns =
            NonZeroUsize::new(self.columns.get().div_ceil(size.get())).unwrap_or(NonZeroUsize::MIN);
        let rows = self.rows.div_ceil(size.get());
        let mut on = vec![false; columns.get().saturating_mul(rows)];
        for (y, row) in self.cells.chunks_exact(self.columns.get()).enumerate() {
            let squares = on.chunks_exact_mut(columns.get()).nth(y / size);
            for (on, cells) in squares.into_iter().flatten().zip(row.chunks(size.get())) {
                *on |= cells.iter().any(|c| if faint { c.dark > 0 } else { c.on });
            }
        }
        let side = size.get().saturating_mul(CELL);
        groups(on, columns, 1)
            .into_iter()
            .filter_map(|g| {
                let wide = g.x1.saturating_sub(g.x0);
                let high = g.y1.saturating_sub(g.y0);
                let short = wide.min(high).saturating_mul(side);
                let long = wide.max(high).saturating_mul(side);
                let thin = short < 40 && long.saturating_mul(2) > short.saturating_mul(5);
                // Under 30 % of the box: rules and frames, not a symbol.
                let sparse =
                    g.count.saturating_mul(10) < wide.saturating_mul(high).saturating_mul(3);
                (short >= 24 && !thin && !sparse).then(|| self.pixel_area(&g, side))
            })
            .collect()
    }

    fn pixel_area(&self, g: &Group, side: usize) -> Area {
        Area {
            x0: g.x0.saturating_mul(side),
            y0: g.y0.saturating_mul(side),
            x1: g.x1.saturating_mul(side).min(self.width),
            y1: g.y1.saturating_mul(side).min(self.height),
        }
    }

    /// The groups of cells in `area` that look like code, each with some
    /// cells around it and the number of its cells that do.
    pub fn seed_groups(&self, area: Area) -> Vec<(Area, usize)> {
        let (columns, rows) = self.span(area);
        let Some(wide) = NonZeroUsize::new(columns.len()) else {
            return Vec::new();
        };
        let mut on = Vec::with_capacity(wide.get().saturating_mul(rows.len()));
        for row in self
            .cells
            .chunks_exact(self.columns.get())
            .take(rows.end)
            .skip(rows.start)
        {
            let row = row.get(columns.clone()).unwrap_or_default();
            on.extend(row.iter().map(|c| c.seed));
        }
        groups(on, wide, REACH)
            .into_iter()
            .map(|g| {
                let x0 = columns.start.saturating_add(g.x0);
                let y0 = rows.start.saturating_add(g.y0);
                let x1 = columns.start.saturating_add(g.x1);
                let y1 = rows.start.saturating_add(g.y1);
                let padded = Group {
                    x0: x0.saturating_sub(PAD),
                    y0: y0.saturating_sub(PAD),
                    x1: x1.saturating_add(PAD),
                    y1: y1.saturating_add(PAD),
                    count: g.count,
                };
                (self.pixel_area(&padded, CELL), g.count)
            })
            .collect()
    }
}

/// Connected cells of a grid: their box, `x1` and `y1` excluded, and how
/// many they are.
struct Group {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    count: usize,
}

/// The groups of set cells no more than `reach` apart.
fn groups(mut on: Vec<bool>, columns: NonZeroUsize, reach: usize) -> Vec<Group> {
    let rows = on.len() / columns;
    let mut groups = Vec::new();
    let mut stack = Vec::new();
    for start in 0..on.len() {
        // A cell is cleared when it is first reached.
        if !on.get_mut(start).is_some_and(std::mem::take) {
            continue;
        }
        stack.push(start);
        let mut count = 0usize;
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        while let Some(at) = stack.pop() {
            count = count.saturating_add(1);
            let (x, y) = (at % columns, at / columns);
            (x0, y0) = (x0.min(x), y0.min(y));
            (x1, y1) = (x1.max(x), y1.max(y));
            let lowest = y.saturating_add(reach).min(rows.saturating_sub(1));
            let rightmost = x.saturating_add(reach).min(columns.get().saturating_sub(1));
            for ny in y.saturating_sub(reach)..=lowest {
                for nx in x.saturating_sub(reach)..=rightmost {
                    let next = ny.saturating_mul(columns.get()).saturating_add(nx);
                    if on.get_mut(next).is_some_and(std::mem::take) {
                        stack.push(next);
                    }
                }
            }
        }
        groups.push(Group {
            x0,
            y0,
            x1: x1.saturating_add(1),
            y1: y1.saturating_add(1),
            count,
        });
    }
    groups
}

/// The difference in a cell's surroundings below which they are one shade.
/// On a noisy scan paper alone differs by 80 or so, so it goes by the
/// difference within the quieter cells (the tenth percentile: paper, unless
/// the image is nearly all code, which has no noise to speak of).
fn contrast(low: &[u8], high: &[u8]) -> u8 {
    let mut counts = [0usize; 256];
    for (&low, &high) in low.iter().zip(high) {
        if let Some(n) = counts.get_mut(usize::from(high.saturating_sub(low))) {
            *n = n.saturating_add(1);
        }
    }
    let mut left = low.len() / 10;
    let mut noise = u8::MAX;
    for (difference, &n) in (0..=u8::MAX).zip(&counts) {
        if n > left {
            noise = difference;
            break;
        }
        left = left.saturating_sub(n);
    }
    let raised = u16::from(noise).saturating_mul(9) / 4;
    u8::try_from(raised)
        .unwrap_or(u8::MAX)
        .clamp(MIN_CONTRAST, MAX_CONTRAST)
}

/// `pick` of each cell and the eight around it.
fn around(values: &[u8], columns: NonZeroUsize, pick: fn(u8, u8) -> u8) -> Vec<u8> {
    let mut across = values.to_vec();
    for (to, from) in across
        .chunks_exact_mut(columns.get())
        .zip(values.chunks_exact(columns.get()))
    {
        for (to, &left) in to.iter_mut().skip(1).zip(from) {
            *to = pick(*to, left);
        }
        for (to, &right) in to.iter_mut().zip(from.iter().skip(1)) {
            *to = pick(*to, right);
        }
    }
    let mut out = across.clone();
    let above = out.iter_mut().skip(columns.get()).zip(&across);
    above.for_each(|(to, &v)| *to = pick(*to, v));
    let below = out.iter_mut().zip(across.iter().skip(columns.get()));
    below.for_each(|(to, &v)| *to = pick(*to, v));
    out
}

/// `value` summed over the window around each cell; outside counts as 0.
fn window_sums(cells: &[Cell], columns: NonZeroUsize, value: fn(&Cell) -> u16) -> Vec<u32> {
    let columns = columns.get();
    let values: Vec<u32> = cells.iter().map(|c| u32::from(value(c))).collect();
    let mut across = values.clone();
    for (to, from) in across
        .chunks_exact_mut(columns)
        .zip(values.chunks_exact(columns))
    {
        for by in 1..=WINDOW {
            let left = to.iter_mut().skip(by).zip(from);
            left.for_each(|(to, &v)| *to = to.saturating_add(v));
            let right = to.iter_mut().zip(from.iter().skip(by));
            right.for_each(|(to, &v)| *to = to.saturating_add(v));
        }
    }
    let mut out = across.clone();
    for by in 1..=WINDOW {
        let by = by.saturating_mul(columns);
        let above = out.iter_mut().skip(by).zip(&across);
        above.for_each(|(to, &v)| *to = to.saturating_add(v));
        let below = out.iter_mut().zip(across.iter().skip(by));
        below.for_each(|(to, &v)| *to = to.saturating_add(v));
    }
    out
}

/// Count the dark pixels of the cell at (`x`, `y`) and the changes to them
/// from the pixel to the left and the one above.
fn count_cell(cell: &mut Cell, pixels: &[u8], width: usize, x: usize, y: usize, threshold: u8) {
    let end = x.saturating_add(CELL).min(width);
    let row = |y: usize| {
        let start = y.saturating_mul(width);
        pixels.get(start.saturating_add(x)..start.saturating_add(end))
    };
    let changes = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(&a, &b)| u16::from((a < threshold) != (b < threshold)))
            .sum::<u16>()
    };
    let (mut dark, mut across, mut down) = (0u16, 0u16, 0u16);
    for line in y..y.saturating_add(CELL) {
        let Some(here) = row(line) else {
            break;
        };
        let count = here.iter().map(|&p| u16::from(p < threshold)).sum::<u16>();
        dark = dark.saturating_add(count);
        // The pixels one to the left of these; the first column has none,
        // so there it is the row against itself, one on.
        let from = line.saturating_mul(width).saturating_add(x);
        let changed = match from.checked_sub(1).filter(|_| x > 0) {
            Some(left) => pixels
                .get(left..left.saturating_add(here.len()))
                .map(|left| changes(here, left)),
            None => here.get(1..).map(|next| changes(next, here)),
        };
        across = across.saturating_add(changed.unwrap_or(0));
        if let Some(above) = line.checked_sub(1).and_then(row) {
            down = down.saturating_add(changes(here, above));
        }
    }
    cell.dark = dark;
    cell.across = across;
    cell.down = down;
}

#[cfg(test)]
mod tests {
    use super::Area;

    #[test]
    fn an_area_is_mostly_in_one_that_covers_it() {
        let area = |x0, y0, x1, y1| Area { x0, y0, x1, y1 };
        let blob = area(100, 100, 300, 300);
        assert!(blob.is_mostly_in(&blob));
        assert!(area(150, 150, 200, 200).is_mostly_in(&blob));
        // 5 % and 6 % out of it.
        assert!(area(95, 100, 195, 200).is_mostly_in(&blob));
        assert!(!area(94, 100, 194, 200).is_mostly_in(&blob));
        assert!(!area(0, 0, 90, 90).is_mostly_in(&blob));
        assert!(!area(0, 0, 400, 400).is_mostly_in(&blob));
    }
}
