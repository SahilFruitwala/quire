//! Shaping and right-to-left order for written text (D273), with harfrust
//! for the OpenType layout and unicode-bidi for UAX #9.
//!
//! Lines are broken in logical order, then each line is reordered (rules L1
//! and L2) and its runs shaped. A run has one embedding level and one
//! script. Each glyph carries the source text it stands for, so that the
//! page can say what was written.
//!
//! The shaper writes the content stream for its lines itself, leaving out
//! only the glyphs' codes, which the document assigns ([`Shaper`] has the
//! layout): the core, without this module, then has little to do (D273).
//!
//! [`Shaper`]: crate::codecs::Shaper

use std::ops::Range;

use harfrust::{
    Buffer, BufferFlags, ClusterLevel, Direction, Font, GlyphId, Script, ShapeOptions, ShaperFont,
};
use unicode_bidi::{BidiClass, ParagraphBidiInfo};

use crate::textdraw::{is_space, may_break, push_hex};

/// One glyph of shaped text. Positions are in font units.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ShapedGlyph {
    gid: u16,
    /// How far the pen moves after this glyph.
    advance: i32,
    /// Where it is drawn, from the pen: right and up.
    dx: i32,
    dy: i32,
    /// Glyphs that stand for their text only together (the page marks them
    /// with `/ActualText`) are next to each other and share this number.
    cluster: u32,
    /// Whether it runs right to left: the cluster's glyphs are then read
    /// from the last to the first.
    rtl: bool,
    /// This glyph's part of the text; may be empty.
    text: String,
}

/// Shape `text`, one paragraph without line breaks or control characters,
/// in member `index` of the font file `font`, broken into lines no wider
/// than `max` font units (infinite for one line), to be shown at `size`
/// points: the built-in [`Shaper`](crate::codecs::Shaper). `None` when the
/// font can't be read.
///
/// The paragraph's direction is that of its first strong character (UAX #9
/// rules P2 and P3). Lines break after spaces and U+200B and between CJK
/// characters; a word wider than a line breaks between clusters. Trailing
/// spaces are left out, as are those a continuation line would start with.
pub fn shape(font: &[u8], index: u32, text: &str, max: f64, size: f64) -> Option<Vec<u8>> {
    let font = Font::new(font.to_vec(), index)?;
    let upm = f64::from(font.units_per_em());
    let shaper = ShaperFont::new(&font);
    let mut out = Vec::new();
    for line in lines(&shaper, font.units_per_em(), text, max)? {
        chunk(&mut out, &write_line(&shaper, upm, &line, size)?)?;
    }
    Some(out)
}

/// `b`, after its length.
fn chunk(out: &mut Vec<u8>, b: &[u8]) -> Option<()> {
    out.extend(u32::try_from(b.len()).ok()?.to_le_bytes());
    out.extend_from_slice(b);
    Some(())
}

/// The content stream of a line being written.
#[derive(Default)]
struct Content {
    /// Not yet in an item: it goes before the next glyph's code.
    bytes: Vec<u8>,
    /// Inside a string of a `TJ` array.
    open: bool,
}

impl Content {
    /// End the `TJ` array, if one is open.
    fn flush(&mut self) {
        if std::mem::take(&mut self.open) {
            self.bytes.extend_from_slice(b">] TJ\n");
        }
    }

    /// `Ts`, to four decimals: writing a float as the document writer does
    /// would add 20 KB to the shaping module.
    fn rise(&mut self, rise: f64) {
        self.flush();
        let n = (rise * 1e4).round() as i64;
        let sign = if n < 0 { "-" } else { "" };
        let n = n.unsigned_abs();
        let number = format!("{sign}{}.{:04}", n / 10_000, n % 10_000);
        let number = number.trim_end_matches('0').trim_end_matches('.');
        self.bytes.extend_from_slice(number.as_bytes());
        self.bytes.extend_from_slice(b" Ts\n");
    }
}

/// One line as [`Shaper`](crate::codecs::Shaper) describes it: `TJ`
/// wherever the pen, which moves by the `/W` widths, is off the shaped
/// position, `Ts` for marks raised or lowered, and `/ActualText` around
/// glyphs that share a cluster number (or a glyph with no text).
fn write_line(font: &ShaperFont, upm: f64, line: &[ShapedGlyph], size: f64) -> Option<Vec<u8>> {
    let em = 1000.0 / upm;
    let units = |v: i32| f64::from(v) * 1000.0 / upm;
    let missing = line.iter().filter(|g| g.gid == 0 && !g.text.is_empty());
    let width: f64 = line.iter().map(|g| units(g.advance)).sum();
    let mut out = width.to_le_bytes().to_vec();
    out.extend(u32::try_from(missing.count()).ok()?.to_le_bytes());
    if line.is_empty() {
        return Some(out);
    }
    // Where the viewer's pen is and where shaping has it, in 1/1000 em.
    let (mut pen, mut at, mut rise) = (0.0, 0.0, 0);
    let mut content = Content::default();
    for cluster in line.chunk_by(|a, b| a.cluster == b.cluster) {
        let marked = cluster.len() > 1 || cluster.iter().any(|g| g.text.is_empty());
        if marked {
            content.flush();
            // In reading order.
            let mut texts: Vec<&str> = cluster.iter().map(|g| g.text.as_str()).collect();
            if cluster.first().is_some_and(|g| g.rtl) {
                texts.reverse();
            }
            // UTF-16BE after a byte-order mark, in hex.
            content
                .bytes
                .extend_from_slice(b"/Span <</ActualText <FEFF");
            for u in texts.concat().encode_utf16() {
                push_hex(&mut content.bytes, u);
            }
            content.bytes.extend_from_slice(b">>> BDC\n");
        }
        for g in cluster {
            if g.dy != rise {
                rise = g.dy;
                content.rise(f64::from(rise) * em * size / 1000.0);
            }
            // A `TJ` number moves the pen left.
            let off = pen - (at + f64::from(g.dx) * em);
            if off.abs() >= 0.5 {
                let off = off.round();
                let before: &[u8] = if content.open { b"> " } else { b"[" };
                content.bytes.extend_from_slice(before);
                let number = (off as i64).to_string();
                content.bytes.extend_from_slice(number.as_bytes());
                content.bytes.extend_from_slice(b" <");
                content.open = true;
                pen -= off;
            } else if !content.open {
                content.bytes.extend_from_slice(b"[<");
                content.open = true;
            }
            chunk(&mut out, &std::mem::take(&mut content.bytes))?;
            let mut item = g.gid.to_le_bytes().to_vec();
            // A glyph whose cluster's text another one carries gets a word
            // joiner: readers show an empty `/ToUnicode` entry as garbage.
            // The missing glyph's CID 0 stands for nothing as it is.
            let text = if g.text.is_empty() && g.gid != 0 {
                "\u{2060}"
            } else {
                &g.text
            };
            item.extend_from_slice(text.as_bytes());
            chunk(&mut out, &item)?;
            // The width `/W` gives the glyph.
            let advance = font.glyph_h_advance(GlyphId::new(u32::from(g.gid)));
            pen += f64::from(units(advance).round() as u16);
            at += units(g.advance);
        }
        if marked {
            content.flush();
            content.bytes.extend_from_slice(b"EMC\n");
        }
    }
    content.flush();
    if rise != 0 {
        content.rise(0.0);
    }
    // The last operator ends where the writer of the stream ends it.
    content.bytes.pop();
    chunk(&mut out, &content.bytes)?;
    chunk(&mut out, &[])?;
    Some(out)
}

/// The lines of `text`, as [`shape`] takes it, each its glyphs left to
/// right.
fn lines<'f>(
    font: &ShaperFont<'f, 'f>,
    upm: u16,
    text: &str,
    max: f64,
) -> Option<Vec<Vec<ShapedGlyph>>> {
    u32::try_from(text.len()).ok()?;
    let bidi = ParagraphBidiInfo::new(text, None);
    let mut p = Paragraph {
        font,
        upm,
        buffer: Some(Buffer::new()),
        scripts: scripts(text),
        text,
        bidi,
    };
    let mut lines = Vec::new();
    if !max.is_finite() || text.is_empty() {
        lines.push(p.line(0..text.len())?);
        return Some(lines);
    }
    // The advance of each grapheme cluster, the only places a line may be
    // cut, measured on the runs shaped whole, as running sums over the
    // text's bytes.
    let mut advances = vec![0i64; text.len()];
    let mut starts = vec![false; text.len()];
    for run in p.runs(0..text.len()) {
        let level = p.bidi.levels.get(run.start)?.is_rtl();
        for g in p.shape_run(0..text.len(), run, level, ClusterLevel::MonotoneGraphemes)? {
            if let Some(a) = advances.get_mut(g.cluster) {
                *a = a.saturating_add(i64::from(g.advance));
            }
            if let Some(s) = starts.get_mut(g.cluster) {
                *s = true;
            }
        }
    }
    let mut sum = 0i64;
    let mut pre = Vec::with_capacity(text.len().saturating_add(1));
    pre.push(0);
    for a in advances {
        sum = sum.saturating_add(a);
        pre.push(sum);
    }
    // Where a line may be cut: cluster starts, not before a combining mark.
    let units: Vec<usize> = starts
        .iter()
        .enumerate()
        .filter(|&(i, &s)| i == 0 || s && p.bidi.original_classes.get(i) != Some(&BidiClass::NSM))
        .map(|(i, _)| i)
        .collect();

    // A line is cut before unit `i`, at byte `at(i)`. It starts at a byte
    // that, after spaces at a break, may be inside a unit.
    let n = units.len();
    let at = |i: usize| units.get(i).copied().unwrap_or(text.len());
    let width = |from: usize, to: usize| {
        let sum = |i: usize| pre.get(i).copied().unwrap_or(0);
        sum(to).saturating_sub(sum(from)) as f64
    };
    // Where the line from `from` cut at `to` ends: before its trailing
    // spaces and the controls among them.
    let end = |from: usize, to: usize| {
        let t = text.get(from..to)?;
        let t = t.trim_end_matches(|c| is_space(c) || steering(c));
        Some(from.saturating_add(t.len()))
    };
    let space = |i: usize| {
        text.get(i..)
            .and_then(|t| t.chars().next())
            .is_some_and(is_space)
    };
    // Read off the text: the shaper removes a U+200B and gives its cluster
    // to a neighbour, so it may be on either side of a unit's start.
    let opportunity = |i: usize| {
        let (Some(a), Some(b)) = (text.get(..i), text.get(i..)) else {
            return false;
        };
        let zwsp = |c| c == '\u{200B}';
        let at_zwsp = a.chars().rev().take_while(|&c| steering(c)).any(zwsp)
            || b.chars().take_while(|&c| steering(c)).any(zwsp);
        match (a.chars().next_back(), b.chars().next()) {
            (Some(a), Some(b)) => at_zwsp && !is_space(b) || may_break(a, b),
            _ => false,
        }
    };
    let mut start = 0usize;
    loop {
        // Greedy: as far as the measured clusters fit.
        let first = units.partition_point(|&u| u <= start);
        let mut brk = None;
        let mut j = first;
        while j < n {
            if opportunity(at(j)) {
                brk = Some(j);
            }
            if !space(at(j)) && width(start, at(j.saturating_add(1))) > max {
                break;
            }
            j = j.saturating_add(1);
        }
        let mut cut = if j < n { brk.unwrap_or(j) } else { n };
        let line = loop {
            let to = end(start, at(cut))?;
            let line = p.line(start..to)?;
            let over = line.iter().map(|g| i64::from(g.advance)).sum::<i64>() as f64 - max;
            if over <= 0.0 || cut <= first {
                break line;
            }
            // Forms at the new line end can be wider than inside the word:
            // move the break back until as much is gone as is too much, to
            // an earlier opportunity (the line's first one, if none is far
            // enough back) and inside a word only when there is none.
            let enough = width(start, to) - over;
            let mut back = None;
            let mut k = cut;
            while k > first {
                k = k.saturating_sub(1);
                if opportunity(at(k)) {
                    back = Some(k);
                    if width(start, end(start, at(k))?) <= enough {
                        break;
                    }
                }
            }
            cut = back.unwrap_or_else(|| {
                let mut k = cut.saturating_sub(1);
                while k > first && width(start, at(k)) > enough {
                    k = k.saturating_sub(1);
                }
                k
            });
        };
        lines.push(line);
        // The next line starts after the spaces and controls at the break.
        let rest = text.get(at(cut)..)?;
        let rest = rest.trim_start_matches(|c| is_space(c) || steering(c));
        if rest.is_empty() {
            break;
        }
        start = text.len().saturating_sub(rest.len());
    }
    Some(lines)
}

/// Merge out-of-order clusters: `logical`, the cluster of each glyph in
/// reading order, is made not to descend, each taking the least of its own
/// and all later ones. The shaper promises this order but does not always
/// keep it (Malayalam U+0D4A U+0D4D U+200D U+0D4A).
fn monotone<'a>(logical: impl DoubleEndedIterator<Item = &'a mut usize>) {
    let mut least = usize::MAX;
    for c in logical.rev() {
        least = least.min(*c);
        *c = least;
    }
}

/// Each byte's script, `Common` and `Inherited` characters taking that of
/// the text before them, or after them at the start.
fn scripts(text: &str) -> Vec<Script> {
    let real = |c: char| {
        let s = harfrust::unicode::script(u32::from(c));
        (s != Script::COMMON && s != Script::INHERITED && s != Script::UNKNOWN).then_some(s)
    };
    let mut last = text.chars().find_map(real).unwrap_or(Script::COMMON);
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        last = real(c).unwrap_or(last);
        out.extend(std::iter::repeat_n(last, c.len_utf8()));
    }
    out
}

/// Characters that steer the layout and are not part of what was written.
fn steering(c: char) -> bool {
    matches!(c, '\u{200B}' | '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// One of harfrust's glyphs; `cluster` is a byte offset in the text.
#[derive(Clone, Copy)]
struct Shaped {
    cluster: usize,
    gid: u16,
    advance: i32,
    dx: i32,
    dy: i32,
}

struct Paragraph<'a, 'f, 't> {
    font: &'a ShaperFont<'f, 'f>,
    upm: u16,
    /// Reused between runs.
    buffer: Option<Buffer>,
    text: &'t str,
    scripts: Vec<Script>,
    bidi: ParagraphBidiInfo<'t>,
}

impl Paragraph<'_, '_, '_> {
    /// `range` split where the embedding level or the script changes.
    fn runs(&self, range: Range<usize>) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut start = range.start;
        let key = |i: usize| (self.bidi.levels.get(i), self.scripts.get(i));
        for i in range.clone().skip(1) {
            if key(i) != key(i.saturating_sub(1)) {
                out.push(start..i);
                start = i;
            }
        }
        if start < range.end {
            out.push(start..range.end);
        }
        out
    }

    /// Shape `run`, part of `line`, to its glyphs in drawing order, with
    /// clusters that do not go back.
    fn shape_run(
        &mut self,
        line: Range<usize>,
        run: Range<usize>,
        rtl: bool,
        clusters: ClusterLevel,
    ) -> Option<Vec<Shaped>> {
        let mut buffer = self.buffer.take()?;
        // Ignorable characters are removed, unless the run is nothing else:
        // it then keeps their invisible glyphs, to carry its text.
        for flags in [BufferFlags::REMOVE_DEFAULT_IGNORABLES, BufferFlags::empty()] {
            buffer.clear();
            let chars = self.text.get(run.clone())?;
            for (i, c) in chars.char_indices() {
                buffer.push(u32::from(c), u32::try_from(run.start.checked_add(i)?).ok()?);
            }
            buffer.set_direction(if rtl {
                Direction::RightToLeft
            } else {
                Direction::LeftToRight
            });
            buffer.set_script(self.scripts.get(run.start).copied());
            buffer.set_cluster_level(clusters);
            buffer.set_flags(flags);
            buffer.set_pre_context(self.text.get(line.start..run.start)?);
            buffer.set_post_context(self.text.get(run.end..line.end)?);
            harfrust::shape(self.font, &mut buffer, ShapeOptions::new()).ok()?;
            if !buffer.is_empty() || chars.chars().all(steering) {
                break;
            }
        }
        let mut glyphs = Vec::with_capacity(buffer.len());
        for (i, p) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
            glyphs.push(Shaped {
                cluster: usize::try_from(i.cluster).ok()?,
                gid: u16::try_from(i.glyph_id).unwrap_or(0),
                advance: p.x_advance,
                dx: p.x_offset,
                dy: p.y_offset,
            });
        }
        self.buffer = Some(buffer);
        let logical = glyphs.iter_mut().map(|g| &mut g.cluster);
        if rtl {
            monotone(logical.rev());
        } else {
            monotone(logical);
        }
        Some(glyphs)
    }

    /// The glyphs of the line `line` (bytes of the text), left to right.
    fn line(&mut self, line: Range<usize>) -> Option<Vec<ShapedGlyph>> {
        let mut out = Vec::new();
        if line.is_empty() {
            return Some(out);
        }
        // UAX #9 L1 and L2 over the line alone: unicode-bidi would copy the
        // whole paragraph's levels for each line of it.
        let visual = ParagraphBidiInfo {
            text: self.text.get(line.clone())?,
            original_classes: self.bidi.original_classes.get(line.clone())?.to_vec(),
            levels: self.bidi.levels.get(line.clone())?.to_vec(),
            paragraph_level: self.bidi.paragraph_level,
            is_pure_ltr: self.bidi.is_pure_ltr,
        };
        let (levels, visual_runs) = visual.visual_runs(0..line.len());
        for v in visual_runs {
            let rtl = levels.get(v.start)?.is_rtl();
            let run = line.start.checked_add(v.start)?..line.start.checked_add(v.end)?;
            // One level, maybe several scripts.
            let mut parts = Vec::new();
            let mut start = run.start;
            for i in run.clone().skip(1) {
                if self.scripts.get(i) != self.scripts.get(i.saturating_sub(1)) {
                    parts.push(start..i);
                    start = i;
                }
            }
            parts.push(start..run.end);
            if rtl {
                parts.reverse();
            }
            for part in parts {
                let level = ClusterLevel::MonotoneCharacters;
                let glyphs = self.shape_run(line.clone(), part.clone(), rtl, level)?;
                self.label(&glyphs, part, rtl, &mut out)?;
            }
        }
        Some(out)
    }

    /// Append the glyphs of run `run` with the text each stands for: a
    /// cluster's characters shared out over its glyphs in reading order.
    ///
    /// Glyphs share a cluster number, for the page to say their text
    /// together with `/ActualText`, where each alone would be misread: when
    /// one has no text of its own, or a mark sits far enough from the pen to
    /// look like a space to what goes by positions. A letter and the marks
    /// on it then go together.
    fn label(
        &self,
        glyphs: &[Shaped],
        run: Range<usize>,
        rtl: bool,
        out: &mut Vec<ShapedGlyph>,
    ) -> Option<()> {
        // Clusters in logical order, so that the next one bounds each.
        let mut clusters: Vec<&[Shaped]> = glyphs.chunk_by(|a, b| a.cluster == b.cluster).collect();
        if rtl {
            clusters.reverse();
        }
        // Each letter with its marks, in logical order. A right-to-left
        // unit is gathered backwards and turned round once: a letter may
        // carry any number of marks.
        let mut units: Vec<Vec<ShapedGlyph>> = Vec::with_capacity(clusters.len());
        for (i, cluster) in clusters.iter().enumerate() {
            let start = if i == 0 {
                run.start
            } else {
                cluster.first()?.cluster
            };
            let end = clusters
                .get(i.saturating_add(1))
                .and_then(|c| c.first())
                .map_or(run.end, |g| g.cluster);
            let mut chars = self.text.get(start..end)?.chars().filter(|c| !steering(*c));
            let count = chars.clone().count();
            let mut texts = vec![String::new(); cluster.len()];
            if cluster.len() <= count {
                for t in &mut texts {
                    t.extend(chars.next());
                }
                if let Some(t) = texts.last_mut() {
                    t.extend(chars);
                }
            } else if let Some(t) = texts.first_mut() {
                t.extend(chars);
            }
            if rtl {
                texts.reverse();
            }
            let mut glyphs: Vec<ShapedGlyph> = cluster
                .iter()
                .zip(texts)
                .map(|(g, text)| ShapedGlyph {
                    gid: g.gid,
                    advance: g.advance,
                    dx: g.dx,
                    dy: g.dy,
                    cluster: 0,
                    rtl,
                    text,
                })
                .collect();
            if rtl {
                glyphs.reverse();
            }
            match units.last_mut() {
                Some(unit) if cluster.iter().all(|g| g.advance == 0) => unit.append(&mut glyphs),
                _ => units.push(glyphs),
            }
        }
        if rtl {
            units.reverse();
        }
        let far = i64::from(self.upm / 10);
        for mut unit in units {
            if rtl {
                unit.reverse();
            }
            let together = unit.iter().any(|g| {
                g.text.is_empty() || g.advance == 0 && i64::from(g.dx).saturating_abs() > far
            });
            let first = out.len();
            for mut g in unit {
                g.cluster = u32::try_from(if together { first } else { out.len() }).ok()?;
                out.push(g);
            }
        }
        Some(())
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    fn font(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// The glyphs of `text`'s lines, no wider than `max` font units.
    fn wrapped(font_name: &str, text: &str, max: f64) -> Vec<Vec<ShapedGlyph>> {
        let font = Font::new(font(font_name), 0).unwrap();
        lines(&ShaperFont::new(&font), font.units_per_em(), text, max).unwrap()
    }

    /// One line's glyphs, shaped without wrapping.
    fn one_line(font_name: &str, text: &str) -> Vec<ShapedGlyph> {
        let mut s = wrapped(font_name, text, f64::INFINITY);
        assert_eq!(s.len(), 1);
        s.remove(0)
    }

    fn advances(glyphs: &[ShapedGlyph]) -> i32 {
        glyphs.iter().map(|g| g.advance).sum()
    }

    fn gids(glyphs: &[ShapedGlyph]) -> Vec<u16> {
        glyphs.iter().map(|g| g.gid).collect()
    }

    /// The texts of the glyphs in drawing order.
    fn drawn(glyphs: &[ShapedGlyph]) -> Vec<&str> {
        glyphs.iter().map(|g| g.text.as_str()).collect()
    }

    /// `(gid, advance, x offset, y offset)` as HarfBuzz gives them, in drawing
    /// order. Made with uharfbuzz 0.57.0 on the fonts here: direction and script
    /// set, cluster level monotone characters, default ignorables removed:
    /// `hb.shape(hb.Font(hb.Face(hb.Blob.from_file_path(path))), buf)`.
    type Placed = (u16, i32, i32, i32);

    #[rustfmt::skip]
    const HARFBUZZ: &[(&str, &str, &[Placed])] = &[
        ("text-arabic.ttf", "بيت", &[
            (109, 0, 229, -434), (8, 817, 0, 0), (117, 0, 54, -17), (10, 360, 0, 0),
            (116, 0, 70, -31), (11, 275, 0, 0),
        ]),
        ("text-arabic.ttf", "لا", &[(5, 300, 0, 0), (54, 218, 0, 0)]),
        ("text-arabic.ttf", "مَرحبا", &[
            (4, 253, 0, 0), (116, 0, 90, -31), (9, 292, 0, 0), (16, 636, 0, 0),
            (20, 404, 0, 0), (127, 0, 157, -196), (60, 456, 0, 0),
        ]),
        ("text-devanagari.ttf", "हिन्दी", &[
            (62, 259, 0, 0), (14, 531, 0, 0), (20, 309, 0, 0), (8, 531, 0, 0), (5, 259, 0, 0),
        ]),
        ("text-devanagari.ttf", "क्षत्रिय", &[
            (15, 717, 0, 0), (63, 259, 0, 0), (27, 552, 0, 0), (11, 580, 0, 0),
        ]),
        ("text-devanagari.ttf", "किताब", &[
            (63, 259, 0, 0), (6, 768, 0, 0), (7, 570, 0, 0), (3, 259, 0, 0), (10, 571, 0, 0),
        ]),
        ("text-thai.ttf", "น้ำ", &[
            (52, 613, 0, 0), (49, 0, 0, 0), (40, 0, -29, 0), (66, 406, 0, 0),
        ]),
        ("text-thai.ttf", "ที่นี่", &[
            (95, 609, 0, 0), (74, 0, -3, 0), (35, 0, -3, 0), (52, 613, 0, 0), (74, 0, 0, 0),
            (35, 0, 0, 0),
        ]),
        ("text-hebrew.ttf", "שָׁלוֹם", &[
            (8, 684, 0, 0), (22, 0, 82, 0), (58, 291, -10, 0), (26, 522, 0, 0), (35, 0, 227, 0),
            (45, 0, 539, 0), (44, 730, 0, 0),
        ]),
        ("text-hebrew.ttf", "(שלום)", &[
            (121, 294, 0, 0), (8, 684, 0, 0), (58, 291, -10, 0), (26, 522, 0, 0), (44, 730, 0, 0),
            (122, 294, 0, 0),
        ]),
    ];

    #[test]
    fn glyphs_match_harfbuzz() {
        for (font, text, want) in HARFBUZZ {
            let got: Vec<Placed> = one_line(font, text)
                .iter()
                .map(|g| (g.gid, g.advance, g.dx, g.dy))
                .collect();
            assert_eq!(&got, want, "{text}");
        }
    }

    #[test]
    fn arabic_letters_join_and_run_right_to_left() {
        // The font's `cmap` glyphs (isolated forms) of ب ي ت and ل ا.
        let isolated = [137, 159, 138, 49, 3];
        let word = one_line("text-arabic.ttf", "بيت");
        assert!(gids(&word).iter().all(|g| !isolated.contains(g)));
        assert!(word.iter().all(|g| g.rtl));
        // The last letter is drawn first, on the left; its dots have no text.
        assert_eq!(drawn(&word), ["", "ت", "", "ي", "", "ب"]);
        let lam_alef = one_line("text-arabic.ttf", "لا");
        assert!(gids(&lam_alef).iter().all(|g| !isolated.contains(g)));
        assert_eq!(drawn(&lam_alef), ["ا", "ل"]);
        // Persian: a zero-width non-joiner stays in the text.
        let text: String = drawn(&one_line("text-arabic.ttf", "می\u{200C}روم"))
            .into_iter()
            .rev()
            .collect();
        assert_eq!(text, "می\u{200C}روم");
    }

    #[test]
    fn mixed_directions_order_and_mirror() {
        let line = one_line("text-arabic.ttf", "مرحبا (abc 123) سلام");
        let visual: String = drawn(&line).concat();
        assert_eq!(visual, "مالس )abc 123( ابحرم");
        // In the right-to-left line "(" is drawn with the ")" glyph and the
        // other way round.
        let open = one_line("text-arabic.ttf", "(")[0].gid;
        let close = one_line("text-arabic.ttf", ")")[0].gid;
        let gid = |t: &str| line.iter().find(|g| g.text == t).unwrap().gid;
        assert_eq!((gid("("), gid(")")), (close, open));

        // A left-to-right paragraph keeps its order around an Arabic phrase.
        let line = one_line("text-arabic.ttf", "abc سلام مرحبا def");
        assert_eq!(drawn(&line).concat(), "abc ابحرم مالس def");
    }

    #[test]
    fn indic_and_thai_reorder_and_stack() {
        // The vowel sign i is drawn before its consonant.
        let word = one_line("text-devanagari.ttf", "किताब");
        assert_eq!(word[0].gid, 63);
        assert_ne!(word[0].gid, one_line("text-devanagari.ttf", "क")[0].gid);
        assert_eq!(drawn(&word).concat(), "किताब");
        // Conjuncts: eight characters, four glyphs.
        assert_eq!(one_line("text-devanagari.ttf", "क्षत्रिय").len(), 4);
        // Sara am splits and the tone mark goes on top; the ring has no text.
        let water = one_line("text-thai.ttf", "น้ำ");
        assert_eq!(water.len(), 4);
        assert_eq!(drawn(&water).concat(), "น้ำ");
    }

    #[test]
    fn each_wrapped_line_is_reordered() {
        for (font_name, text, want) in [
            (
                "text-arabic.ttf",
                "مرحبا بيت سلام مرحبا بيت سلام",
                ["مرحبا بيت سلام", "مرحبا بيت سلام"],
            ),
            (
                "text-hebrew.ttf",
                "שלום עולם שלום עולם שלום עולם",
                ["שלום עולם שלום", "עולם שלום עולם"],
            ),
        ] {
            // Wide enough for the wider of the two lines and no more.
            let max = want.map(|w| advances(&one_line(font_name, w)));
            let shaped = wrapped(font_name, text, f64::from(max[0].max(max[1]) + 1));
            assert_eq!(shaped.len(), 2, "{text}");
            for (line, want) in shaped.iter().zip(want) {
                // The first word is on the right.
                let visual: String = drawn(line).concat();
                assert_eq!(visual.chars().rev().collect::<String>(), want);
            }
        }
    }

    #[test]
    fn zero_width_spaces_break_and_long_words_break_between_clusters() {
        let thai = |t: &str, max| wrapped("text-thai.ttf", t, max);
        let width = |t: &str| f64::from(advances(&thai(t, f64::INFINITY)[0]));
        // With U+200B the break is there; without it the word breaks anywhere.
        let s = thai("น้ำ\u{200B}ที่นี่", width("น้ำที่") + 1.0);
        let texts: Vec<String> = s.iter().map(|l| drawn(l).concat()).collect();
        assert_eq!(texts, ["น้ำ", "ที่นี่"]);
        let s = thai("น้ำที่นี่", width("น้ำที่") + 1.0);
        let texts: Vec<String> = s.iter().map(|l| drawn(l).concat()).collect();
        assert_eq!(texts, ["น้ำที่", "นี่"]);

        // An Arabic word far wider than the line: every line fits, its letters
        // take their forms again at each break, and nothing is lost.
        let word = "مرحبابيتسلام".repeat(3);
        let s = wrapped("text-arabic.ttf", &word, 1500.0);
        assert!(s.len() > 5);
        let mut read = String::new();
        for l in &s {
            assert!(advances(l) <= 1500);
            read.extend(drawn(l).concat().chars().rev());
        }
        assert_eq!(read, word);
        // Narrower than one cluster: one a line, and marks stay with letters.
        let s = wrapped("text-arabic.ttf", "بَيَتَ", 1.0);
        let texts: Vec<String> = s
            .iter()
            .map(|l| drawn(l).concat().chars().rev().collect())
            .collect();
        assert_eq!(texts, ["بَ", "يَ", "تَ"]);
        // Trailing and leading spaces are left out, as in unshaped text.
        let s = wrapped("text-arabic.ttf", "بيت    سلام  ", 2000.0);
        let texts: Vec<String> = s
            .iter()
            .map(|l| drawn(l).concat().chars().rev().collect())
            .collect();
        assert_eq!(texts, ["بيت", "سلام"]);
    }

    #[test]
    fn odd_input_does_not_fail() {
        let data = font("text-arabic.ttf");
        assert_eq!(wrapped("text-arabic.ttf", "", 100.0), [vec![]]);
        assert!(shape(b"not a font", 0, "بيت", 100.0, 12.0).is_none());
        assert!(shape(&data, 7, "بيت", 100.0, 12.0).is_none());
        for text in [
            "\u{200B}",
            "\u{200D}",
            "\u{200F}\u{202E}\u{2069}",
            "   ",
            "\u{64E}\u{64E}",
            "\u{200B}بيت\u{200B}",
            "ب\u{2029}ب",
            "a\u{202E}bc\u{202C}بيت",
            "\u{10FFFF}ب\u{E000}",
        ] {
            for max in [f64::INFINITY, 1000.0, 0.0, -1.0, f64::NAN] {
                assert!(shape(&data, 0, text, max, 12.0).is_some(), "{text:?} {max}");
            }
        }
    }

    #[test]
    fn a_long_paragraph_wraps() {
        let text = "مرحبا بيت سلام ".repeat(4000);
        let s = wrapped("text-arabic.ttf", &text, 20_000.0);
        assert!(s.len() > 500);
    }

    /// A single-direction line's text in reading order.
    fn logical(glyphs: &[ShapedGlyph]) -> String {
        let mut t = drawn(glyphs);
        if glyphs.first().is_some_and(|g| g.rtl) {
            t.reverse();
        }
        t.concat()
    }

    fn texts(font_name: &str, text: &str, max: f64) -> Vec<String> {
        wrapped(font_name, text, max)
            .iter()
            .map(|l| logical(l))
            .collect()
    }

    /// The Mn and Mc characters of the texts below.
    fn mark(c: char) -> bool {
        "\u{93E}\u{93F}\u{940}\u{94D}\u{9BE}\u{9BF}\u{9C0}\u{9C7}\u{9CB}\u{9CC}\u{9CD}\u{BBE}\u{BBF}\u{BC0}\u{BC6}\u{BCA}\u{BCC}\u{BCD}\u{17B6}\u{17B8}\u{17C1}\u{17C4}\u{17C6}\u{17D2}"
            .contains(c)
    }

    #[test]
    fn no_line_starts_with_a_combining_mark() {
        // The font has only the Devanagari; where lines break is the
        // shaper's clusters, whatever the glyphs.
        for text in [
            "काकीकाकी",
            "किताबक्षत्रिय",
            "কাকীকোকৌকিকে",
            "காகீகொகௌகிகெ",
            "កាកីកោកេកំក្ក",
        ] {
            let font = "text-devanagari.ttf";
            let whole = advances(&one_line(font, text));
            for max in (0..=whole).step_by(7) {
                let got = texts(font, text, f64::from(max));
                assert_eq!(got.concat(), text, "{max}");
                assert!(got.iter().all(|l| !l.starts_with(mark)), "{max}: {got:?}");
            }
        }
    }

    #[test]
    fn zero_width_spaces_break_right_to_left_text() {
        let hebrew = "שלום\u{200B}עולם";
        assert_eq!(texts("text-hebrew.ttf", hebrew, 3000.0), ["שלום", "עולם"]);
        let font = "text-arabic.ttf";
        let width = |t: &str| advances(&one_line(font, t));
        let max = width("سلام").max(width("مرحبا")) + 100;
        assert_eq!(
            texts(font, "سلام\u{200B}مرحبا", f64::from(max)),
            ["سلام", "مرحبا"]
        );
    }

    #[test]
    fn out_of_order_clusters_are_merged() {
        for (from, want) in [
            (vec![0, 0, 1, 0, 0, 0], vec![0; 6]),
            (vec![0, 6, 3, 9], vec![0, 3, 3, 9]),
            (vec![5, 2, 7, 4, 8], vec![2, 2, 4, 4, 8]),
            (vec![0, 1, 1, 2], vec![0, 1, 1, 2]),
            (vec![], vec![]),
        ] {
            let mut got = from.clone();
            monotone(got.iter_mut());
            assert_eq!(got, want, "{from:?}");
        }
        // Malayalam, whose clusters come out 0, 0, 1, 0, 0, 0 even without
        // glyphs for it.
        let text = "\u{D4A}\u{D4D}\u{200D}\u{D4A}";
        assert_eq!(texts("text-devanagari.ttf", text, f64::INFINITY), [text]);
        assert_eq!(texts("text-devanagari.ttf", text, 100.0).concat(), text);
    }

    /// `got`, the lines of `source`, are all of it but for ZWSP, bidi
    /// controls and spaces at the breaks.
    fn nothing_lost(source: &str, got: &[String], context: &str) {
        let source: String = source.chars().filter(|c| !steering(*c)).collect();
        let mut rest = source.as_str();
        for (i, line) in got.iter().enumerate() {
            if i > 0 {
                rest = rest.trim_start_matches(is_space);
            }
            rest = rest
                .strip_prefix(line.as_str())
                .unwrap_or_else(|| panic!("{context}: {got:?}"));
        }
        assert!(rest.chars().all(is_space), "{context}: {got:?}");
    }

    #[test]
    fn wrapping_loses_nothing() {
        for max in [1500.0, 2000.0] {
            for text in ["ם \u{FE0F}ם", "ם \u{34F}ש", "ם \u{5B0}ם", "םם  \u{5B0}ם"] {
                nothing_lost(text, &texts("text-hebrew.ttf", text, max), text);
            }
        }
        for (font, strings) in [
            (
                "text-hebrew.ttf",
                &[
                    "ם \u{FE0F}ם",
                    "ם \u{34F}ש",
                    "ם \u{5B0}ם",
                    "שלום \u{5B0}\u{5B0} עולם",
                    "שלום \u{200F} \u{200F}עולם \u{200F}",
                    "  שָׁלוֹם   עוֹלָם  ",
                    "שלום\u{200B} \u{200B}עולם\u{200B}",
                    "ם \u{FE0F}",
                    "ם \u{FE0F} ם",
                    "ם \u{200D}",
                    "שלום\u{202B}עולם\u{202C} שלום",
                ][..],
            ),
            (
                "text-arabic.ttf",
                &["سلام \u{200F}", "مَرحبا \u{64E}سلام بيت", "می\u{200C}روم لا"][..],
            ),
            (
                "text-devanagari.ttf",
                &["किताब \u{93E}हिन्दी क्षत्रिय", "क \u{200D}ष \u{FE0F}क"][..],
            ),
        ] {
            for text in strings {
                for max in (0..6000).step_by(130).chain([1, 1500]) {
                    let got = texts(font, text, f64::from(max));
                    nothing_lost(text, &got, &format!("{text:?} {max}"));
                }
            }
        }
    }

    #[test]
    fn a_space_before_a_bidi_control_is_trimmed() {
        let font = "text-arabic.ttf";
        let want = advances(&one_line(font, "سلام"));
        for text in ["سلام \u{200F}", "سلام \u{200F} \u{202C}"] {
            let got = wrapped(font, text, 100_000.0);
            assert_eq!(got.len(), 1);
            assert_eq!(advances(&got[0]), want, "{text:?}");
        }
    }

    #[test]
    fn a_line_too_wide_once_shaped_backs_off_to_a_word() {
        // U+200B does not stop letters joining, so the forms at a break
        // there differ from those measured.
        let font = "text-arabic.ttf";
        let words = ["بيت", "سلام", "بب", "مرحبا", "تت", "سس"];
        for glue in ["\u{200B}", " "] {
            let text = words.repeat(3).join(glue);
            let widest = words
                .iter()
                .map(|w| advances(&one_line(font, w)))
                .max()
                .unwrap();
            for max in (widest + 100..6000).step_by(11) {
                for line in texts(font, &text, f64::from(max)) {
                    let mut rest = line.replace(' ', "");
                    while let Some(w) = words.iter().find(|w| rest.starts_with(**w)) {
                        rest.drain(..w.len());
                    }
                    assert!(rest.is_empty(), "{glue:?} {max}: {line:?}");
                }
            }
        }
    }
}
