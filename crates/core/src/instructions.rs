//! "Tricky" TrueType fonts (DFKaiShu, MingLiU and such) are only drawn
//! right by running their instructions, which move the parts of composite
//! glyphs into place (D303). Instead of an interpreter in the renderer,
//! [`Placer`] runs them with skrifa, for each glyph the renderer draws, and
//! answers with the resulting outline as a simple glyph.
//!
//! Which fonts need it is skrifa's answer (by family name or table
//! checksums). Instructions run at a size of one pixel per font unit, so the
//! outlines stay in font units.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{
    DrawError, DrawSettings, Engine, HintingInstance, HintingOptions, OutlineGlyph,
    OutlineGlyphCollection, OutlinePen, Target,
};
use skrifa::raw::TableProvider;
use skrifa::raw::tables::glyf::bytecode::HintErrorKind;
use skrifa::raw::tables::glyf::{Glyf, Glyph};
use skrifa::raw::tables::loca::Loca;
use skrifa::{FontRef, GlyphId, MetadataProvider};

// What bounds a hostile font. skrifa stops a glyph's program at a fixed
// number of instructions, but says nothing of how many one took, and an
// instruction may visit every point of the glyph or of the twilight zone.

/// Most time one font's instructions get, in milliseconds. Glyphs asked for
/// after that keep their stored outlines.
const BUDGET_MS: f64 = 2000.0;
/// Most points and most parts (itself and its components, all the way down)
/// of a glyph whose instructions are run.
const MAX_HINTED: Cost = Cost {
    points: 4096,
    parts: 128,
};
/// Most points and parts of a glyph drawn at all; larger ones come out
/// empty.
const MAX_DRAWN: Cost = Cost {
    points: 65_535,
    parts: 1024,
};
/// Glyphs whose program may run over skrifa's budget before the rest of the
/// font is left unhinted.
const MAX_FAILURES: u32 = 8;
/// Deepest composite nesting.
const MAX_DEPTH: u32 = 8;
/// Largest twilight zone and stack a font may ask for.
const MAX_TWILIGHT: u16 = 4096;
const MAX_STACK: u16 = 16_384;
/// Most bytes of glyphs a [`Placer`] keeps, so as not to run one twice.
const MAX_KEPT: usize = 32 << 20;

/// The glyphs of one font as its instructions place them, each worked out
/// when first asked for.
///
/// A font's instructions get 2 seconds in all, so what a crafted font draws
/// can depend on how fast the machine is. `wasm32-unknown-unknown` has no
/// clock: give one to [`Placer::with_clock`], or the time isn't bounded.
pub struct Placer {
    font: Vec<u8>,
    hinter: HintingInstance,
    /// Milliseconds since an arbitrary start.
    now: fn() -> f64,
    state: Mutex<State>,
}

/// Milliseconds since an arbitrary start.
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
fn clock() -> f64 {
    static START: std::sync::LazyLock<std::time::Instant> =
        std::sync::LazyLock::new(std::time::Instant::now);
    START.elapsed().as_secs_f64() * 1000.0
}

/// There is none here, and asking `std` for one panics.
#[cfg(all(target_family = "wasm", target_os = "unknown"))]
fn clock() -> f64 {
    0.0
}

impl Placer {
    /// The glyphs of `font`, a TrueType file. `None` when the font doesn't
    /// need its instructions to be drawn right, or can't be read.
    pub fn new(font: &[u8]) -> Option<Placer> {
        Placer::with_clock(font, clock)
    }

    /// As [`Placer::new`], timed by `now`, in milliseconds.
    pub fn with_clock(font: &[u8], now: fn() -> f64) -> Option<Placer> {
        let start = now();
        let f = FontRef::new(font).ok()?;
        let outlines = f.outline_glyphs();
        if !outlines.require_interpreter() {
            return None;
        }
        let upem = f.head().ok()?.units_per_em();
        let maxp = f.maxp().ok()?;
        if !(16..=16384).contains(&upem)
            || maxp.max_twilight_points().unwrap_or(0) > MAX_TWILIGHT
            || maxp.max_stack_elements().unwrap_or(0) > MAX_STACK
        {
            return None;
        }
        // Runs the font's own setup programs.
        let hinter = HintingInstance::new(
            &outlines,
            Size::new(f32::from(upem)),
            LocationRef::default(),
            HintingOptions {
                engine: Engine::Interpreter,
                target: Target::Mono,
            },
        )
        .ok()?;
        let count = usize::from(maxp.num_glyphs());
        Some(Placer {
            font: font.to_vec(),
            hinter,
            now,
            state: Mutex::new(State {
                spent: (now() - start).max(0.0),
                failures: 0,
                sizes: vec![None; count],
                runs: vec![Run::Not; count],
                kept: HashMap::new(),
                kept_bytes: 0,
            }),
        })
    }

    /// Glyph `gid` as its instructions place it: a simple `glyf` entry
    /// without instructions, empty for no outline. `None` for the outline the
    /// font stores: the glyph is out of range, its instructions fail or cost
    /// too much, its result doesn't fit a `glyf` entry, or the font's time is
    /// spent.
    pub fn glyph(&self, gid: u16) -> Option<Vec<u8>> {
        let font = FontRef::new(&self.font).ok()?;
        let tables = Tables {
            outlines: font.outline_glyphs(),
            loca: font.loca(None).ok()?,
            glyf: font.glyf().ok()?,
        };
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if usize::from(gid) >= state.sizes.len() {
            return None;
        }
        if let Some(body) = state.kept.get(&gid) {
            return Some(body.clone());
        }
        let size = state.size(&tables, gid);
        if size.parts == 0 || !size.within(MAX_DRAWN) {
            return Some(Vec::new());
        }
        let body = self.run(&tables, &mut state, gid)?;
        let kept_bytes = state.kept_bytes.saturating_add(body.len());
        if kept_bytes <= MAX_KEPT {
            state.kept_bytes = kept_bytes;
            state.kept.insert(gid, body.clone());
        }
        Some(body)
    }

    /// Glyph `gid`'s entry with its instructions run, `None` when they aren't
    /// or fail.
    fn run(&self, tables: &Tables<'_>, state: &mut State, gid: u16) -> Option<Vec<u8>> {
        if !state.size(tables, gid).within(MAX_HINTED) || state.run_of(gid) == Run::OverBudget {
            return None;
        }
        // One call draws a composite's parts too, with no look at the clock
        // in between. So each part is run alone first, and the composite only
        // if their times fit in what is left.
        if let Some(Glyph::Composite(g)) = tables.glyph(gid) {
            let mut ahead = 0.0;
            for c in g.components() {
                let Ok(part) = u16::try_from(c.glyph.to_u32()) else {
                    continue;
                };
                ahead += self.time_of(tables, state, part)?;
                if state.spent + ahead > BUDGET_MS {
                    return None;
                }
            }
        }
        if state.spent >= BUDGET_MS || state.failures >= MAX_FAILURES {
            return None;
        }
        let glyph = tables.outlines.get(GlyphId::from(gid))?;
        let failures = state.failures;
        let start = (self.now)();
        let left = BUDGET_MS - state.spent;
        let again = || (self.now)() - start < left;
        let body = hinted(&glyph, &self.hinter, &mut state.failures, again);
        let took = ((self.now)() - start).max(0.0);
        state.spent += took;
        let run = if state.failures == failures {
            Run::Took(took)
        } else {
            Run::OverBudget
        };
        if let Some(slot) = state.runs.get_mut(usize::from(gid)) {
            *slot = run;
        }
        body
    }

    /// Milliseconds glyph `gid`'s instructions take, running them if they
    /// haven't been; `None` when they can't be.
    fn time_of(&self, tables: &Tables<'_>, state: &mut State, gid: u16) -> Option<f64> {
        if state.run_of(gid) == Run::Not {
            if state.size(tables, gid).parts == 0 {
                return Some(0.0);
            }
            self.run(tables, state, gid);
        }
        match state.run_of(gid) {
            Run::Took(ms) => Some(ms),
            Run::Not | Run::OverBudget => None,
        }
    }
}

/// The `glyf` entry for `glyph` with its instructions run, `None` when that
/// fails. A program with a fault is run a second time if `again` allows.
fn hinted(
    glyph: &OutlineGlyph,
    hinter: &HintingInstance,
    failures: &mut u32,
    again: impl Fn() -> bool,
) -> Option<Vec<u8>> {
    // Pedantic, only to be told of a program that runs over the budget: it
    // is otherwise cut off without a word.
    let mut pen = Pen::default();
    match glyph.draw(DrawSettings::hinted(hinter, true), &mut pen) {
        Ok(_) => pen.glyph(),
        Err(DrawError::HintingFailed(e))
            if matches!(e.kind, HintErrorKind::ExceededExecutionBudget) =>
        {
            *failures = failures.saturating_add(1);
            None
        }
        // A fault that FreeType and viewers pass over.
        Err(DrawError::HintingFailed(_)) if again() => {
            let mut pen = Pen::default();
            glyph
                .draw(DrawSettings::hinted(hinter, false), &mut pen)
                .ok()?;
            pen.glyph()
        }
        Err(_) => None,
    }
}

/// What drawing a glyph involves.
#[derive(Clone, Copy, Default)]
struct Cost {
    points: u32,
    parts: u32,
}

impl Cost {
    /// More than anything allowed.
    const HUGE: Cost = Cost {
        points: u32::MAX,
        parts: u32::MAX,
    };

    fn within(self, max: Cost) -> bool {
        self.points <= max.points && self.parts <= max.parts
    }

    fn plus(self, other: Cost) -> Cost {
        Cost {
            points: self.points.saturating_add(other.points),
            parts: self.parts.saturating_add(other.parts),
        }
    }
}

/// What skrifa and [`State::measure`] read, borrowed from the font's bytes.
struct Tables<'a> {
    outlines: OutlineGlyphCollection<'a>,
    loca: Loca<'a>,
    glyf: Glyf<'a>,
}

impl<'a> Tables<'a> {
    fn glyph(&self, gid: u16) -> Option<Glyph<'a>> {
        self.loca
            .get(GlyphId::from(gid), &self.glyf)
            .and_then(|g| g.into_glyph())
    }
}

/// What is known of a font's glyphs.
struct State {
    /// Milliseconds spent on the font's instructions.
    spent: f64,
    /// Programs that ran over skrifa's budget.
    failures: u32,
    /// By glyph ID, once measured.
    sizes: Vec<Option<Measured>>,
    /// By glyph ID.
    runs: Vec<Run>,
    /// Glyphs placed, so that one is the same when asked for again.
    kept: HashMap<u16, Vec<u8>>,
    kept_bytes: usize,
}

/// What came of running a glyph's instructions.
#[derive(Clone, Copy, PartialEq)]
enum Run {
    Not,
    /// The milliseconds they took.
    Took(f64),
    OverBudget,
}

/// A glyph measured: what drawing it involves, and how deep its components
/// go (0 for a simple glyph).
#[derive(Clone, Copy, Default)]
struct Measured {
    cost: Cost,
    height: u32,
}

impl State {
    fn run_of(&self, gid: u16) -> Run {
        self.runs.get(usize::from(gid)).copied().unwrap_or(Run::Not)
    }

    /// What drawing glyph `gid` involves, found before skrifa is asked to
    /// load it: composites that use each other can make one of any size. No
    /// parts for an empty glyph.
    fn size(&mut self, tables: &Tables<'_>, gid: u16) -> Cost {
        if let Some(size) = self.measure(tables, gid, 0) {
            return size.cost;
        }
        // Nested too deep, or in a circle.
        self.set(gid, Cost::HUGE, 0);
        Cost::HUGE
    }

    /// Glyph `gid`, met `depth` composites down; `None` when that makes the
    /// nesting too deep. Only what holds at any depth is remembered.
    fn measure(&mut self, tables: &Tables<'_>, gid: u16, depth: u32) -> Option<Measured> {
        match self.sizes.get(usize::from(gid)) {
            Some(Some(size)) => {
                return (depth.saturating_add(size.height) <= MAX_DEPTH).then_some(*size);
            }
            Some(None) => {}
            None => return Some(Measured::default()),
        }
        let mut height = 0;
        let cost = match tables.glyph(gid) {
            None => Cost::default(),
            Some(Glyph::Simple(g)) => Cost {
                points: u32::try_from(g.num_points()).unwrap_or(u32::MAX),
                parts: 1,
            },
            Some(Glyph::Composite(_)) if depth >= MAX_DEPTH => return None,
            Some(Glyph::Composite(g)) => {
                let mut sum = Cost {
                    points: 0,
                    parts: 1,
                };
                height = 1;
                for c in g.components() {
                    let Ok(id) = u16::try_from(c.glyph.to_u32()) else {
                        continue;
                    };
                    let part = self.measure(tables, id, depth.saturating_add(1))?;
                    height = height.max(part.height.saturating_add(1));
                    sum = sum.plus(Cost {
                        points: part.cost.points,
                        parts: part.cost.parts.max(1),
                    });
                    if !sum.within(MAX_DRAWN) {
                        height = 0;
                        break;
                    }
                }
                sum
            }
        };
        Some(self.set(gid, cost, height))
    }

    fn set(&mut self, gid: u16, cost: Cost, height: u32) -> Measured {
        let size = Measured { cost, height };
        if let Some(slot) = self.sizes.get_mut(usize::from(gid)) {
            *slot = Some(size);
        }
        size
    }
}

/// Collects an outline as the points of a simple glyph.
#[derive(Default)]
struct Pen {
    /// `(x, y, on the curve)`.
    points: Vec<(i16, i16, bool)>,
    /// Each contour's last point.
    ends: Vec<u16>,
    /// The open contour's first point.
    start: usize,
    /// Something a `glyf` entry can't hold.
    bad: bool,
}

impl Pen {
    fn push(&mut self, x: f32, y: f32, on: bool) {
        let unit = |v: f32| {
            let v = v.round();
            // Also refuses NaN.
            (v >= f32::from(i16::MIN) && v <= f32::from(i16::MAX)).then_some(v as i16)
        };
        match (unit(x), unit(y)) {
            (Some(x), Some(y)) if self.points.len() < usize::from(u16::MAX) => {
                self.points.push((x, y, on));
            }
            _ => self.bad = true,
        }
    }

    /// The outline as a `glyf` entry, empty without points.
    fn glyph(&self) -> Option<Vec<u8>> {
        if self.bad {
            return None;
        }
        if self.ends.is_empty() {
            return Some(Vec::new());
        }
        let contours = i16::try_from(self.ends.len()).ok()?;
        let mut flags = Vec::with_capacity(self.points.len());
        let (mut xs, mut ys) = (Vec::new(), Vec::new());
        let (mut last_x, mut last_y) = (0i16, 0i16);
        let (mut min_x, mut min_y) = (i16::MAX, i16::MAX);
        let (mut max_x, mut max_y) = (i16::MIN, i16::MIN);
        for &(x, y, on) in &self.points {
            // A step too long for 16 bits has no encoding.
            let dx = x.checked_sub(last_x)?;
            let dy = y.checked_sub(last_y)?;
            flags.push(
                u8::from(on) | delta(dx, 0x02, 0x10, &mut xs) | delta(dy, 0x04, 0x20, &mut ys),
            );
            (last_x, last_y) = (x, y);
            (min_x, min_y) = (min_x.min(x), min_y.min(y));
            (max_x, max_y) = (max_x.max(x), max_y.max(y));
        }
        let mut out = Vec::new();
        for v in [contours, min_x, min_y, max_x, max_y] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        for end in &self.ends {
            out.extend_from_slice(&end.to_be_bytes());
        }
        // No instructions.
        out.extend_from_slice(&[0, 0]);
        out.append(&mut flags);
        out.append(&mut xs);
        out.append(&mut ys);
        Some(out)
    }
}

/// One coordinate step, appended to `out`; returns its flag bits.
fn delta(d: i16, short: u8, same_or_positive: u8, out: &mut Vec<u8>) -> u8 {
    if d == 0 {
        same_or_positive
    } else if let Ok(byte) = u8::try_from(d.unsigned_abs()) {
        out.push(byte);
        if d > 0 {
            short | same_or_positive
        } else {
            short
        }
    } else {
        out.extend_from_slice(&d.to_be_bytes());
        0
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.points.len();
        self.push(x, y, true);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.push(x, y, true);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.push(cx, cy, false);
        self.push(x, y, true);
    }

    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.bad = true;
    }

    fn close(&mut self) {
        let len = self.points.len();
        // The contour closes itself: drop a last point back at the start.
        if len > self.start.saturating_add(1) && self.points.last() == self.points.get(self.start) {
            self.points.pop();
        }
        if let Some(end) = self.points.len().checked_sub(1)
            && end >= self.start
        {
            match u16::try_from(end) {
                Ok(end) => self.ends.push(end),
                Err(_) => self.bad = true,
            }
        }
        self.start = self.points.len();
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::ttf::Font;
    use std::cell::Cell;

    /// Made by `scripts/gen-tricky-font.py`, which says what each glyph does.
    const TRICKY: &[u8] = include_bytes!("../tests/data/tricky.ttf");
    const PART: u16 = 1;
    const A: u16 = 2;
    const LOOPS: u16 = 3;
    const ROUND: u16 = 4;
    const TOP: u16 = 5;
    const FAULT: u16 = 6;

    /// `(xMin, yMin, xMax, yMax)` of a glyph as placed.
    fn bounds(placer: &Placer, gid: u16) -> Option<(i16, i16, i16, i16)> {
        let glyph = placer.glyph(gid)?;
        let at = |i: usize| Some(i16::from_be_bytes([*glyph.get(i)?, *glyph.get(i + 1)?]));
        Some((at(2)?, at(4)?, at(6)?, at(8)?))
    }

    /// The part on its own, and where the instructions put `A`'s parts.
    const ONE: Option<(i16, i16, i16, i16)> = Some((100, 100, 300, 300));
    const TWO: Option<(i16, i16, i16, i16)> = Some((100, 100, 700, 300));

    fn empty(placer: &Placer, gid: u16) -> bool {
        placer.glyph(gid) == Some(Vec::new())
    }

    /// The fixture with another family name of the same length.
    fn renamed() -> Vec<u8> {
        let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_be_bytes).collect() };
        let (from, to) = (utf16("MingLiU"), utf16("Plainly"));
        let mut font = TRICKY.to_vec();
        let mut changed = 0;
        for i in 0..font.len() - from.len() {
            if font[i..].starts_with(&from) {
                font[i..i + from.len()].copy_from_slice(&to);
                changed += 1;
            }
        }
        assert!(changed > 0);
        font
    }

    /// The fixture with these glyphs.
    fn with_glyphs(glyphs: &[Vec<u8>]) -> Vec<u8> {
        let font = Font::parse_lenient(TRICKY).unwrap();
        let (mut glyf, mut loca) = (Vec::new(), Vec::new());
        for g in glyphs {
            loca.extend((glyf.len() as u32).to_be_bytes());
            glyf.extend_from_slice(g);
            glyf.resize(glyf.len().next_multiple_of(4), 0);
        }
        loca.extend((glyf.len() as u32).to_be_bytes());
        let table = |tag: &[u8; 4]| font.table(tag).unwrap().to_vec();
        let mut head = table(b"head");
        head[50..52].copy_from_slice(&1u16.to_be_bytes());
        let mut maxp = table(b"maxp");
        maxp[4..6].copy_from_slice(&(glyphs.len() as u16).to_be_bytes());
        let mut hhea = table(b"hhea");
        hhea[34..36].copy_from_slice(&(glyphs.len() as u16).to_be_bytes());
        // Each glyph's side bearing is its `xMin`, as in any sound font: an
        // outline is moved by the difference.
        let hmtx = glyphs
            .iter()
            .flat_map(|g| {
                let x_min = g.get(2..4).unwrap_or(&[0, 0]);
                [0x03, 0xE8, x_min[0], x_min[1]]
            })
            .collect();
        // In the order of their tags, as the table directory must be.
        let tables: [(&[u8; 4], Vec<u8>); 8] = [
            (b"fpgm", table(b"fpgm")),
            (b"glyf", glyf),
            (b"head", head),
            (b"hhea", hhea),
            (b"hmtx", hmtx),
            (b"loca", loca),
            (b"maxp", maxp),
            (b"name", table(b"name")),
        ];
        let mut out = vec![0, 1, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0];
        let mut at = out.len() + 16 * tables.len();
        for (tag, data) in &tables {
            out.extend_from_slice(*tag);
            // No checksum: nothing here reads it.
            for v in [0, at, data.len()] {
                out.extend((v as u32).to_be_bytes());
            }
            at += data.len().next_multiple_of(4);
        }
        for (_, data) in &tables {
            out.extend_from_slice(data);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        out
    }

    fn glyph(gid: u16) -> Vec<u8> {
        Font::parse_lenient(TRICKY)
            .unwrap()
            .glyph_bytes(gid)
            .to_vec()
    }

    /// A composite of these glyphs, without instructions.
    fn composite_of(parts: &[u16]) -> Vec<u8> {
        // `xMin` and `yMin` 100, as `part`'s.
        let mut g = vec![0xFF, 0xFF, 0, 100, 0, 100, 1, 44, 1, 44];
        for (i, of) in parts.iter().enumerate() {
            // Byte arguments that are offsets; MORE_COMPONENTS but the last.
            let flags: u16 = 0x0002 | if i + 1 < parts.len() { 0x0020 } else { 0 };
            g.extend(flags.to_be_bytes());
            g.extend(of.to_be_bytes());
            g.extend([0, 0]);
        }
        g
    }

    /// A composite of `n` copies of glyph `of`.
    fn composite(of: u16, n: usize) -> Vec<u8> {
        composite_of(&vec![of; n])
    }

    thread_local! {
        static TIME: Cell<f64> = const { Cell::new(0.0) };
        static STEP: Cell<f64> = const { Cell::new(0.0) };
    }

    /// A clock that moves by `STEP` each time it is read, so that every
    /// program run takes that long.
    fn fake_clock() -> f64 {
        TIME.set(TIME.get() + STEP.get());
        TIME.get()
    }

    /// A placer for `font` whose programs each take `ms`.
    fn slow(font: &[u8], ms: f64) -> Placer {
        STEP.set(ms);
        Placer::with_clock(font, fake_clock).unwrap()
    }

    #[test]
    fn leaves_other_fonts() {
        assert!(Placer::new(include_bytes!("../tests/data/text-cjk.ttf")).is_none());
        assert!(Placer::new(include_bytes!("../tests/data/text-latin.ttf")).is_none());
        assert!(Placer::new(&renamed()).is_none());
    }

    #[test]
    fn instructions_place_the_parts() {
        let p = Placer::new(TRICKY).unwrap();
        // The second square is 400 to the right of where it is stored.
        assert_eq!(bounds(&p, A), TWO);
        assert_eq!(bounds(&p, PART), ONE);
        assert_eq!(bounds(&p, TOP), Some((100, 100, 300, 700)));
        // A fault that FreeType passes over doesn't undo the rest.
        assert_eq!(bounds(&p, FAULT), Some((100, 100, 300, 700)));
        // A program that never ends leaves the glyph as stored.
        assert_eq!(p.glyph(LOOPS), None);
        assert_eq!(bounds(&p, ROUND), Some((100, 100, 700, 700)));
        assert!(empty(&p, 0));
        assert_eq!(p.glyph(7), None);
        assert_eq!(p.glyph(u16::MAX), None);

        // Simple glyphs without instructions: A has two contours, ends 3, 7.
        let a = p.glyph(A).unwrap();
        assert_eq!(&a[..2], &[0, 2]);
        assert_eq!(&a[10..16], &[0, 3, 0, 7, 0, 0]);
    }

    #[test]
    fn a_glyph_is_the_same_in_any_order_and_again() {
        let first = Placer::new(TRICKY).unwrap();
        let forward: Vec<_> = (0..7).map(|g| first.glyph(g)).collect();
        let second = Placer::new(TRICKY).unwrap();
        let mut backward: Vec<_> = (0..7).rev().map(|g| second.glyph(g)).collect();
        backward.reverse();
        assert_eq!(forward, backward);
        for g in 0..7 {
            assert_eq!(first.glyph(g), forward[usize::from(g)]);
            // And from a placer asked for nothing else.
            assert_eq!(
                Placer::new(TRICKY).unwrap().glyph(g),
                forward[usize::from(g)]
            );
        }
    }

    #[test]
    fn stops_after_programs_that_run_over_the_budget() {
        let placer = |loops: usize| {
            let mut glyphs = vec![Vec::new(), glyph(PART), glyph(A)];
            glyphs.extend(std::iter::repeat_n(glyph(LOOPS), loops));
            glyphs.push(glyph(A));
            (
                Placer::new(&with_glyphs(&glyphs)).unwrap(),
                glyphs.len() as u16 - 1,
            )
        };
        let most = MAX_FAILURES as u16;
        let (p, last) = placer(usize::from(most) - 1);
        for gid in 3..last {
            assert_eq!(p.glyph(gid), None);
        }
        assert_eq!(bounds(&p, last), TWO);
        let (p, last) = placer(usize::from(most));
        assert_eq!(bounds(&p, 2), TWO);
        // One glyph asked for again and again counts once.
        for _ in 0..20 {
            assert_eq!(p.glyph(3), None);
        }
        assert_eq!(bounds(&p, PART), ONE);
        for gid in 3..last {
            assert_eq!(p.glyph(gid), None);
        }
        assert_eq!(p.glyph(last), None);
        // What was placed before is still the same.
        assert_eq!(bounds(&p, 2), TWO);
    }

    #[test]
    fn a_font_of_endless_programs_is_soon_left() {
        let glyphs = vec![glyph(LOOPS); 3000];
        let p = Placer::new(&with_glyphs(&glyphs)).unwrap();
        for gid in 0..3000 {
            assert_eq!(p.glyph(gid), None);
        }
        let state = p.state.lock().unwrap();
        assert_eq!(state.failures, MAX_FAILURES);
    }

    #[test]
    fn a_composite_of_an_endless_part_is_as_stored() {
        // 4 has a part that loops for ever; 5 doesn't.
        let glyphs = [
            Vec::new(),
            glyph(PART),
            glyph(A),
            glyph(LOOPS),
            composite_of(&[PART, 3]),
            composite_of(&[PART, PART]),
        ];
        let p = Placer::new(&with_glyphs(&glyphs)).unwrap();
        assert_eq!(p.glyph(4), None);
        assert_eq!(bounds(&p, 5), ONE);
        assert_eq!(p.state.lock().unwrap().failures, 1);
    }

    #[test]
    fn composites_of_any_size_are_bounded() {
        // Glyph 2 contains itself; 3 and up are 30 copies of the one before,
        // 30^8 squares in all.
        let mut glyphs = vec![Vec::new(), glyph(PART), composite(2, 2)];
        glyphs.push(composite(PART, 30));
        for of in 3..10 {
            glyphs.push(composite(of, 30));
        }
        let p = Placer::new(&with_glyphs(&glyphs)).unwrap();
        assert!(empty(&p, 2));
        assert!(empty(&p, 10));
        assert_eq!(bounds(&p, 3), ONE);
        // Too many parts to hint, few enough to draw.
        assert_eq!(p.glyph(4), None);
    }

    #[test]
    fn deep_and_circular_composites_measured_in_any_order() {
        // Glyph 1 + n is n composites deep, up to 10; 12 and 13 use each
        // other; 14 has a part before the one that leads to them.
        let mut glyphs = vec![Vec::new(), glyph(PART)];
        for of in 1..11 {
            glyphs.push(composite(of, 1));
        }
        glyphs.push(composite(13, 2));
        glyphs.push(composite(12, 2));
        glyphs.push(composite_of(&[4, 12]));
        let font = with_glyphs(&glyphs);
        let orders: [&[u16]; 4] = [
            &[11, 10, 9, 8, 5, 1, 4, 14, 12, 13],
            &[1, 4, 5, 8, 9, 10, 11, 13, 12, 14],
            &[14, 12, 4, 11, 8, 9, 13, 5, 10, 1],
            &[9, 1, 10, 4, 13, 8, 14, 11, 12, 5],
        ];
        for order in orders {
            let p = Placer::new(&font).unwrap();
            for &gid in order {
                // 8 deep is the most: glyphs 1 to 9.
                if gid <= 9 {
                    assert_eq!(bounds(&p, gid), ONE, "{gid} in {order:?}");
                } else {
                    assert!(empty(&p, gid), "{gid} in {order:?}");
                }
            }
        }
    }

    #[test]
    fn a_font_gets_two_seconds() {
        let mut glyphs = vec![Vec::new()];
        glyphs.extend(std::iter::repeat_n(glyph(TOP), 6));
        let font = with_glyphs(&glyphs);
        // The setup takes one step, and each of three glyphs another.
        let p = slow(&font, 500.0);
        let top = Some((100, 100, 300, 700));
        for gid in 1..4 {
            assert_eq!(bounds(&p, gid), top);
        }
        for gid in 4..7 {
            assert_eq!(p.glyph(gid), None);
        }
        // What was placed stays so, and an empty glyph costs nothing.
        assert_eq!(bounds(&p, 1), top);
        assert!(empty(&p, 0));
        // Setup that takes it all leaves every glyph.
        let p = slow(&font, BUDGET_MS);
        assert_eq!(p.glyph(1), None);
    }

    #[test]
    fn a_program_with_a_fault_isnt_run_again_once_the_time_is_gone() {
        let font = with_glyphs(&[Vec::new(), glyph(FAULT)]);
        let top = Some((100, 100, 300, 700));
        assert_eq!(bounds(&slow(&font, 500.0), 1), top);
        // The setup takes 1200 ms, and the first run 1200 more.
        assert_eq!(slow(&font, 1200.0).glyph(1), None);
    }

    #[test]
    fn a_composite_runs_only_when_its_parts_fit_the_time_left() {
        let glyphs = [
            Vec::new(),
            glyph(PART),
            glyph(A),
            composite(PART, 100),
            composite(PART, 3),
        ];
        let font = with_glyphs(&glyphs);
        // 100 parts of 100 ms are past the time, though one is not: skrifa
        // is asked only for that one.
        let p = slow(&font, 100.0);
        let before = TIME.get();
        assert_eq!(p.glyph(3), None);
        assert_eq!(TIME.get() - before, 200.0);
        assert_eq!(bounds(&p, PART), ONE);
        assert_eq!(bounds(&p, 4), ONE);
    }

    #[test]
    fn a_contour_step_too_long_for_a_glyph_is_refused() {
        let mut pen = Pen::default();
        pen.move_to(-30_000.0, 0.0);
        pen.line_to(30_000.0, 0.0);
        pen.close();
        assert!(pen.glyph().is_none());
        let mut pen = Pen::default();
        pen.move_to(0.0, 40_000.0);
        pen.close();
        assert!(pen.glyph().is_none());
    }

    #[test]
    fn damaged_fonts_do_not_panic() {
        let draw = |font: &[u8]| {
            if let Some(p) = Placer::new(font) {
                for gid in 0..8 {
                    let _ = p.glyph(gid);
                }
            }
        };
        for len in 0..TRICKY.len() {
            draw(&TRICKY[..len]);
        }
        for i in 0..TRICKY.len() {
            for flip in [0x01, 0x80, 0xFF] {
                let mut font = TRICKY.to_vec();
                font[i] ^= flip;
                draw(&font);
            }
        }
        draw(b"");
        draw(&[0, 1, 0, 0, 0xFF, 0xFF]);
    }
}
