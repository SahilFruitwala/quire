//! Structured text extraction (#126).
//!
//! A page's text as characters with quads, font, size and colour, grouped
//! into lines and blocks in reading order. Built on the content walk
//! ([`walk_page_lenient`]), glyph geometry (D47) and the Unicode mapping (#125):
//!
//! 1. **Characters.** Every shown glyph, in content order, mapped to
//!    Unicode (U+FFFD when the font doesn't say). Marked content with
//!    `/ActualText` replaces the glyphs it covers. Glyphs entirely off the
//!    visible page are dropped. Coordinates are displayed-page coordinates
//!    ([`DisplayFrame`]): points, origin top-left, y down, after `/Rotate`.
//! 2. **Fake bold.** A glyph drawn again at almost the same place with the
//!    same text and size (a common way to embolden) is kept once.
//! 3. **Lines.** Consecutive characters that continue along the same
//!    baseline form a line; a second pass joins pieces of one baseline that
//!    the content drew out of order. Spaces are inserted where the gap
//!    between two characters is wider than [`SPACE_GAP`] of the size.
//! 4. **Blocks.** Consecutive lines that step down by at most two sizes,
//!    overlap and have a similar size form a block.
//! 5. **Reading order.** Blocks of each writing direction are ordered by
//!    cutting the page at whitespace: columns left to right when a cut
//!    separates paragraphs (blocks of two or more lines) on both sides,
//!    otherwise bands top to bottom. Vertical writing reads its columns
//!    right to left.

use std::sync::Arc;

use crate::content::{
    GraphicsState, Matrix, Rect, Visit, concat, matrix_of, parse_charged, walk_ops,
    walk_page_lenient,
};
use crate::document::Document;
use crate::error::Result;
use crate::font::{Font, FontStyle};
use crate::object::{Dict, ObjId, Object};
use crate::pagetree::Page;
use crate::redact::DisplayFrame;
use crate::render::oc::OptionalContent;
use crate::sortkey::order_of;

pub(crate) mod actual;
mod bidi;
pub mod html;
#[cfg(feature = "pattern-search")]
pub mod pattern;
pub mod search;

pub use search::SearchOptions;

/// A gap wider than this fraction of the font size between two characters
/// on a line reads as a space.
pub const SPACE_GAP: f64 = 0.1;

/// Pieces of one baseline drawn out of order are joined when the gap
/// between them is at most this many sizes. LaTeX's two-column gutter is
/// one size, so this stays under it.
const MERGE_GAP: f64 = 0.8;

/// Characters examined, over a page, to fit pieces into the gaps of a line:
/// each try reads the whole line, so many pieces of one line cost its square.
const MERGE_BUDGET: usize = 20_000_000;

/// Blocks cut, over a page, to find the reading order: each band peeled off
/// cuts all that is left again.
const CUT_BUDGET: usize = 20_000_000;

/// Four corners of a character, in displayed-page coordinates: origin side
/// on the descent line, far side on the descent line, far side on the
/// ascent line, origin side on the ascent line. For upright horizontal
/// text that is bottom-left, bottom-right, top-right, top-left.
pub type Quad = [(f64, f64); 4];

/// What [`Document::page_text`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextOptions {
    /// Keep a character drawn again over itself (fake bold) only once.
    /// Default true.
    pub dedupe: bool,
    /// Keep ligature characters (U+FB00–U+FB06) as they are instead of
    /// spelling them out (`ﬁ` → `f`, `i`). Default false.
    pub ligatures: bool,
    /// Order blocks by layout ([`self`] step 5). False keeps them in the
    /// order the content draws them. Default true.
    pub reading_order: bool,
}

impl Default for TextOptions {
    fn default() -> Self {
        TextOptions {
            dedupe: true,
            ligatures: false,
            reading_order: true,
        }
    }
}

/// One character.
#[derive(Debug, Clone, PartialEq)]
pub struct TextChar {
    pub c: char,
    pub quad: Quad,
    /// The glyph origin on the baseline.
    pub origin: (f64, f64),
    /// Font size in points, as displayed.
    pub size: f64,
    /// Index into [`TextPage::fonts`].
    pub font: usize,
    /// sRGB colour as `0xRRGGBB` (fill colour, or stroke colour for
    /// stroked text). Device colours are converted naively; patterns and
    /// unknown spaces read as black.
    pub colour: u32,
    /// A space Quire inserted for a gap (its quad spans the gap).
    pub synthetic: bool,
}

/// A line: characters along one baseline, in reading order.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    pub bbox: Rect,
    /// Unit vector of the writing direction, in displayed coordinates
    /// (`(1, 0)` for upright horizontal text, `(0, 1)` for vertical
    /// writing).
    pub dir: (f64, f64),
    /// Vertical writing mode (`WMode 1`).
    pub vertical: bool,
    pub chars: Vec<TextChar>,
}

impl TextLine {
    /// The line's characters as a string.
    pub fn text(&self) -> String {
        self.chars.iter().map(|c| c.c).collect()
    }
}

/// Whether `c` starts a word that continues a hyphenated one: ASCII
/// `a`–`z`, or a character below U+2000 (the cased scripts) that
/// lowercases to itself. Not `char::is_lowercase`, whose Unicode table is
/// several KB of WASM that nothing else needs (D106).
fn lowercase(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_lowercase()
    } else {
        u32::from(c) < 0x2000 && c.to_lowercase().eq(std::iter::once(c))
    }
}

/// A block: lines of one paragraph or cell, top to bottom.
#[derive(Debug, Clone, PartialEq)]
pub struct TextBlock {
    pub bbox: Rect,
    pub lines: Vec<TextLine>,
}

/// A font characters refer to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextFont {
    /// `/BaseFont` without its subset tag.
    pub name: Arc<str>,
    pub style: FontStyle,
}

/// A page's text.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextPage {
    /// Displayed size in points.
    pub width: f64,
    pub height: f64,
    pub fonts: Vec<TextFont>,
    /// Blocks in reading order.
    pub blocks: Vec<TextBlock>,
}

impl TextPage {
    /// Plain text: each line followed by a newline, and a blank line after
    /// each block.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for b in &self.blocks {
            for l in &b.lines {
                out.extend(l.chars.iter().map(|c| c.c));
                out.push('\n');
            }
            out.push('\n');
        }
        out
    }

    /// Plain text as [`TextPage::text`], with words broken across lines
    /// joined again (D106). A line inside a block that ends in a soft
    /// hyphen (U+00AD), or in a hyphen (`-`, U+2010) after a letter with
    /// the next line starting with a lowercase letter, loses the hyphen
    /// and its line break. A hyphen in a word with `/`, `@` or `:` (a URL,
    /// path or address) stays. Compounds broken at their own hyphen
    /// ("self-" / "deception") are joined too: telling them apart needs a
    /// dictionary. Only the plain text changes: lines,
    /// characters and quads stay as they are.
    pub fn text_dehyphenated(&self) -> String {
        let mut out = String::new();
        for b in &self.blocks {
            let mut join = false;
            for (li, l) in b.lines.iter().enumerate() {
                let mut chars: &[TextChar] = &l.chars;
                if join {
                    let start = chars
                        .iter()
                        .position(|c| !c.c.is_whitespace())
                        .unwrap_or(chars.len());
                    chars = chars.get(start..).unwrap_or_default();
                }
                let end = chars
                    .iter()
                    .rposition(|c| !c.c.is_whitespace())
                    .map_or(0, |i| i.saturating_add(1));
                let next = b
                    .lines
                    .get(li.saturating_add(1))
                    .and_then(|n| n.chars.iter().find(|c| !c.c.is_whitespace()))
                    .map(|c| c.c);
                let at = |back: usize| {
                    end.checked_sub(back)
                        .and_then(|i| chars.get(i))
                        .map(|c| c.c)
                };
                join = match (at(1), next) {
                    (Some('\u{AD}'), Some(_)) => true,
                    (Some('-' | '\u{2010}'), Some(n)) => {
                        // Not in a URL, path or address ("one-way" in a
                        // link): the word before the hyphen has no `/`,
                        // `@` or `:`.
                        let word = chars.get(..end.saturating_sub(1)).unwrap_or_default();
                        let plain = word
                            .iter()
                            .rev()
                            .take_while(|c| !c.c.is_whitespace())
                            .all(|c| !matches!(c.c, '/' | '@' | ':'));
                        plain
                            && lowercase(n)
                            && at(2).is_some_and(|c| c.is_ascii_alphabetic() || !c.is_ascii())
                    }
                    _ => false,
                };
                if join {
                    let kept = chars.get(..end.saturating_sub(1)).unwrap_or_default();
                    out.extend(kept.iter().map(|c| c.c));
                } else {
                    out.extend(chars.iter().map(|c| c.c));
                    out.push('\n');
                }
            }
            out.push('\n');
        }
        out
    }

    /// Every line, in reading order.
    pub fn lines(&self) -> impl Iterator<Item = &TextLine> {
        self.blocks.iter().flat_map(|b| b.lines.iter())
    }
}

impl Document {
    /// The text of page `index` (0-based); see [`crate::text`].
    pub fn page_text(&self, index: usize, opts: &TextOptions) -> Result<TextPage> {
        let _op = self.operation();
        let (page, mut c) = self.collector(index, None)?;
        walk_page_lenient(self, &page, &mut |v| c.visit(self, v))?;
        let blocks = layout(std::mem::take(&mut c.raws), opts);
        Ok(c.into_page(blocks))
    }

    /// The text a drawing of page `index` shows, for the SVG text layer:
    /// as [`Document::page_text`] with the default options, but without
    /// text in layers hidden under `layers` (D95, D283), and with the text
    /// of the annotations drawn when `annotations`, each one's in blocks of
    /// its own after the page's. Characters that would take more than
    /// `max_bytes` to gather are refused. Also what the Word converter
    /// reads, in the WebAssembly module's case through a hidden method of
    /// the JavaScript binding (D315).
    #[doc(hidden)]
    pub fn drawn_text(
        &self,
        index: usize,
        annotations: bool,
        layers: &[(ObjId, bool)],
        max_bytes: usize,
    ) -> Result<TextPage> {
        let _op = self.operation();
        let opts = TextOptions::default();
        let oc = OptionalContent::of(self, layers);
        let (page, mut c) = self.collector(index, oc.as_ref())?;
        c.room = max_bytes;
        walk_page_lenient(self, &page, &mut |v| c.visit(self, v))?;
        let mut blocks = layout(std::mem::take(&mut c.raws), &opts);
        if annotations {
            // An appearance's MCIDs aren't the page's.
            c.structs = Default::default();
            self.appearances(&page, oc.as_ref(), &mut |ap, parent, m| {
                c.appearance(self, ap, parent, m);
                blocks.extend(layout(std::mem::take(&mut c.raws), &opts));
                self.check_work()
            })?;
        }
        if c.room == 0 {
            return Err(crate::render::vector::too_big(max_bytes));
        }
        Ok(c.into_page(blocks))
    }

    /// Page `index` and an empty collector of its text.
    fn collector<'o>(
        &self,
        index: usize,
        oc: Option<&'o OptionalContent>,
    ) -> Result<(Page, Collector<'o>)> {
        // One page from the cached tree: `pages()` would clone them all.
        let page = self.page_tree()?.pages.get(index).cloned().ok_or_else(|| {
            crate::error::Error::new(
                crate::error::ErrorKind::InvalidArgument,
                "page index out of range",
            )
        })?;
        self.start_page(page.id);
        let frame = DisplayFrame::of(self, &page);
        let (width, height) = frame.size();
        let c = Collector {
            frame,
            area: Rect::new(0.0, 0.0, width, height),
            fonts: Vec::new(),
            raws: Vec::new(),
            marked: Vec::new(),
            structs: actual::page_actual(self, &page),
            used: Vec::new(),
            oc,
            skip: None,
            room: usize::MAX,
        };
        Ok((page, c))
    }
}

/// Steps 2 to 5: characters laid out into blocks.
#[inline(never)]
fn layout(raws: Vec<Raw>, opts: &TextOptions) -> Vec<TextBlock> {
    let keep = opts.dedupe.then(|| dedupe_flags(&raws));
    // Lines of nothing but spaces carry no text (and mustn't be merged
    // into the gaps of others).
    let lines: Vec<Line> = build_lines(raws, keep)
        .into_iter()
        .filter(|l| !l.chars.iter().all(Raw::is_space))
        .collect();
    let lines = merge_lines(lines, MERGE_BUDGET);
    let blocks = build_blocks(lines);
    let blocks = if opts.reading_order {
        order_blocks(blocks)
    } else {
        blocks
    };
    blocks.into_iter().map(|b| finish_block(b, opts)).collect()
}

// ---------------------------------------------------------------------
// Step 1: characters.

/// A shown glyph (or an `/ActualText` replacement) before layout.
#[derive(Debug, Clone)]
struct Raw {
    text: String,
    quad: Quad,
    origin: (f64, f64),
    /// Where the glyph's advance ends: the next glyph's origin when
    /// nothing moves the pen in between.
    next: (f64, f64),
    dir: (f64, f64),
    size: f64,
    font: usize,
    colour: u32,
    vertical: bool,
    /// Content order.
    seq: usize,
    synthetic: bool,
    /// Text standing in for something drawn (an image, a path) with
    /// `/ActualText`: its box says little about where words break, so a
    /// space goes between it and its neighbours.
    stands_in: bool,
}

fn dot(p: (f64, f64), d: (f64, f64)) -> f64 {
    p.0 * d.0 + p.1 * d.1
}

/// The direction perpendicular to `d`, towards the next line (down for
/// upright text).
fn normal(d: (f64, f64)) -> (f64, f64) {
    (-d.1, d.0)
}

impl Raw {
    /// Start and end along the writing direction.
    fn span(&self) -> (f64, f64) {
        extent(&self.quad, self.dir)
    }

    /// Position of the baseline across the writing direction.
    fn base(&self) -> f64 {
        dot(self.origin, normal(self.dir))
    }

    fn is_space(&self) -> bool {
        self.text.chars().all(char::is_whitespace)
    }
}

#[inline(never)]
fn extent(q: &Quad, d: (f64, f64)) -> (f64, f64) {
    q.iter()
        .map(|p| dot(*p, d))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        })
}

fn bbox_of(points: &[(f64, f64)]) -> Rect {
    let mut r: Option<Rect> = None;
    for &(x, y) in points {
        match r.as_mut() {
            Some(r) => r.include(x, y),
            None => r = Some(Rect::new(x, y, x, y)),
        }
    }
    r.unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0))
}

/// The quad spanning `along` × `across` in the frame of `d`.
#[inline(never)]
fn frame_quad(d: (f64, f64), along: (f64, f64), across: (f64, f64)) -> Quad {
    let n = normal(d);
    let at = |a: f64, b: f64| (a * d.0 + b * n.0, a * d.1 + b * n.1);
    // Origin side on the descent line: larger `across` is further down.
    [
        at(along.0, across.1),
        at(along.1, across.1),
        at(along.1, across.0),
        at(along.0, across.0),
    ]
}

struct Collector<'o> {
    frame: DisplayFrame,
    /// What can be seen, in displayed-page coordinates: the page, or the
    /// part of it an annotation's appearance is clipped to.
    area: Rect,
    fonts: Vec<TextFont>,
    raws: Vec<Raw>,
    /// Open marked-content sections: `None` unless the section has
    /// `/ActualText`.
    marked: Vec<Option<Marked>>,
    /// Structure elements' `/ActualText` by the page's MCIDs.
    structs: actual::PageActual,
    /// Structure elements whose text a section already gave.
    used: Vec<usize>,
    /// The layers that hide content; `None` to read hidden content too.
    oc: Option<&'o OptionalContent>,
    /// The hidden content being passed over.
    skip: Option<Skip>,
    /// The bytes of characters it may still gather; 0 once over.
    room: usize,
}

/// Hidden content (D95): a `/OC` section, or a hidden XObject's content.
struct Skip {
    /// The form depth of what is passed over; less means it has ended.
    depth: usize,
    /// For a section, how many are open inside it; `None` for an XObject.
    open: Option<usize>,
}

/// A marked-content section with `/ActualText`.
struct Marked {
    text: String,
    /// Where its characters start in `raws`.
    start: usize,
    /// What it draws (images, filled and stroked paths), in displayed-page
    /// coordinates, for text with no glyphs of its own.
    drawn: Option<Rect>,
    /// Where the pen is at its start.
    pen: (f64, f64),
    size: f64,
    /// Some of its content is hidden.
    hid: bool,
}

impl Collector<'_> {
    fn into_page(self, blocks: Vec<TextBlock>) -> TextPage {
        let (width, height) = self.frame.size();
        TextPage {
            width,
            height,
            fonts: self.fonts,
            blocks,
        }
    }

    /// The text of one annotation's appearance, placed by `m`, as
    /// rendering draws it: under its `/Matrix`, clipped to its `/BBox`,
    /// with its own resources or `parent`'s. One that can't be read gives
    /// none.
    fn appearance(&mut self, doc: &Document, ap: &Object, parent: Option<&Dict>, m: Matrix) {
        let Ok(Object::Stream(s)) = doc.resolve(ap) else {
            return;
        };
        let get = |key: &[u8]| s.dict.get(key).and_then(|o| doc.resolve(o).ok());
        if get(b"Subtype")
            .and_then(Object::as_name)
            .is_some_and(|t| t != b"Form")
        {
            return;
        }
        let Ok(data) = doc.decoded(s) else { return };
        let start = GraphicsState {
            ctm: concat(&matrix_of(get(b"Matrix")), &m),
            ..GraphicsState::default()
        };
        let (width, height) = self.frame.size();
        let mut area = Rect::new(0.0, 0.0, width, height);
        if let Some(b) = Rect::from_array(get(b"BBox")) {
            let Some(seen) = self.displayed(b.transform(&start.ctm)).intersect(&area) else {
                return;
            };
            area = seen;
        }
        self.area = area;
        self.marked.clear();
        self.skip = None;
        let res = dict_of(doc, s.dict.get(b"Resources")).or(parent);
        // Over the work limit, the caller's check gives the error.
        if let Ok(ops) = parse_charged(doc, &data) {
            walk_ops(doc, &ops, res, start, &mut |v| self.visit(doc, v));
        }
    }

    /// A rectangle of page space, in displayed-page coordinates.
    fn displayed(&self, a: Rect) -> Rect {
        let (x0, y0) = self.frame.to_display(a.x0, a.y0);
        let (x1, y1) = self.frame.to_display(a.x1, a.y1);
        Rect::new(x0, y0, x1, y1)
    }

    /// Whether this operation is in hidden content, or starts some.
    fn hidden(&mut self, doc: &Document, v: &Visit<'_>) -> bool {
        let Some(oc) = self.oc else { return false };
        let depth = v.location.depth;
        if let Some(skip) = &mut self.skip {
            if depth >= skip.depth {
                if depth == skip.depth
                    && let Some(open) = skip.open
                {
                    match v.op.operator() {
                        b"BMC" | b"BDC" => skip.open = Some(open.saturating_add(1)),
                        b"EMC" => match open.checked_sub(1) {
                            Some(n) => skip.open = Some(n),
                            None => self.skip = None,
                        },
                        _ => {}
                    }
                }
                return true;
            }
            // The form it was in has ended.
            self.skip = None;
        }
        let operands = v.op.operands();
        let skip = match v.op.operator() {
            b"BDC" if operands.first().and_then(Object::as_name) == Some(b"OC".as_slice()) => {
                // A group is told by its reference, so it stays unresolved.
                let props = match operands.get(1) {
                    Some(Object::Name(n)) => v
                        .resources
                        .and_then(|r| dict_of(doc, r.get(b"Properties")))
                        .and_then(|p| p.get(n.as_bytes())),
                    other => other,
                };
                props.is_some_and(|p| !oc.visible(doc, p)).then_some(Skip {
                    depth,
                    open: Some(0),
                })
            }
            b"Do" => x_object(doc, v)
                .and_then(|d| d.get(b"OC"))
                .is_some_and(|o| !oc.visible(doc, o))
                .then_some(Skip {
                    depth: depth.saturating_add(1),
                    open: None,
                }),
            _ => None,
        };
        if skip.is_none() {
            return false;
        }
        for m in self.marked.iter_mut().flatten() {
            m.hid = true;
        }
        self.skip = skip;
        true
    }

    fn visit(&mut self, doc: &Document, v: &Visit<'_>) {
        if self.hidden(doc, v) {
            return;
        }
        match v.op.operator() {
            b"BMC" => self.marked.push(None),
            b"BDC" => {
                let m = self.begin(doc, v);
                self.marked.push(m);
            }
            b"EMC" => {
                if let Some(Some(m)) = self.marked.pop() {
                    self.replace(m);
                }
            }
            _ => {
                if self.marked.iter().any(Option::is_some) {
                    self.paint(doc, v);
                }
            }
        }
        if let Some(font) = v.font
            && !v.glyphs.is_empty()
        {
            self.glyphs(font, v);
        }
    }

    /// A `BDC` with `/ActualText`: its own, else the text of the structure
    /// element its `/MCID` belongs to (once per element).
    fn begin(&mut self, doc: &Document, v: &Visit<'_>) -> Option<Marked> {
        let props = property_list(doc, v)?;
        let text = match props.get(b"ActualText").and_then(|o| doc.resolve(o).ok()) {
            Some(Object::String(s)) => crate::fill::decode_text(&s.bytes),
            _ => {
                // MCIDs in a form XObject with its own `/StructParents`
                // belong to that, not the page's (not mapped). A form
                // without one is read as part of the page: Quire's resize
                // and N-up (D121) move a page's content into such a form,
                // keeping the page's `/StructParents`.
                let mcid = props.get(b"MCID").and_then(|o| doc.resolve(o).ok());
                let Some(Object::Integer(mcid)) = mcid else {
                    return None;
                };
                if let Some(form) = v.location.form
                    && doc
                        .get(form)
                        .ok()
                        .and_then(Object::as_dict)
                        .is_none_or(|d| d.get(b"StructParents").is_some())
                {
                    return None;
                }
                let (group, text) = self.structs.get(*mcid)?;
                if self.used.contains(&group) {
                    // Another section already shows it: this one adds nothing.
                    String::new()
                } else {
                    self.used.push(group);
                    text.to_owned()
                }
            }
        };
        let t = &v.state.text;
        let m = concat(&t.matrix, &v.state.ctm);
        Some(Marked {
            text,
            start: self.raws.len(),
            drawn: None,
            pen: self.frame.to_display(m[4], m[5]),
            size: (t.size * self.frame.unit).max(0.0),
            hid: false,
        })
    }

    /// Note what a painting operation covers, for the open sections.
    fn paint(&mut self, doc: &Document, v: &Visit<'_>) {
        let area = match v.op.operator() {
            b"Do" => x_object(doc, v)
                .is_some_and(|d| d.get(b"Subtype").and_then(Object::as_name) == Some(b"Image"))
                .then(|| Rect::new(0.0, 0.0, 1.0, 1.0).transform(&v.state.ctm)),
            b"BI" => Some(Rect::new(0.0, 0.0, 1.0, 1.0).transform(&v.state.ctm)),
            b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" => v.path,
            _ => None,
        };
        let Some(a) = area else { return };
        let r = self.displayed(a);
        if !(r.x0.is_finite() && r.x1.is_finite() && r.y0.is_finite() && r.y1.is_finite()) {
            return;
        }
        for m in self.marked.iter_mut().flatten() {
            match &mut m.drawn {
                Some(d) => {
                    d.include(r.x0, r.y0);
                    d.include(r.x1, r.y1);
                }
                None => m.drawn = Some(r),
            }
        }
    }

    /// Count `bytes` of gathered text; false once there's no room.
    fn take(&mut self, bytes: usize) -> bool {
        self.room = self.room.saturating_sub(bytes);
        self.room > 0
    }

    fn font_id(&mut self, font: &Font) -> usize {
        if let Some(i) = self
            .fonts
            .iter()
            .position(|f| f.name == font.name && f.style == font.style)
        {
            return i;
        }
        self.fonts.push(TextFont {
            name: font.name.clone(),
            style: font.style,
        });
        self.fonts.len().saturating_sub(1)
    }

    #[inline(never)]
    fn glyphs(&mut self, font: &Font, v: &Visit<'_>) {
        let st = v.state;
        let t = &st.text;
        // The linear part of the text rendering matrix (constant across
        // the operation: showing text only moves Tm's translation).
        let m = concat(
            &concat(
                &[t.size * t.horizontal_scale, 0.0, 0.0, t.size, 0.0, t.rise],
                &t.matrix,
            ),
            &st.ctm,
        );
        // Type 3 glyph space isn't 1/1000 em.
        let em = font.matrix[2].hypot(font.matrix[3]) * 1000.0;
        let unit = self.frame.unit;
        let size = m[2].hypot(m[3]) * em * unit;
        if !(size.is_finite() && size > 1e-6) {
            return;
        }
        let user_dir = if font.vertical {
            (-m[2], -m[3])
        } else {
            (m[0], m[1])
        };
        let (ox, oy) = self.frame.to_display(0.0, 0.0);
        let (dx, dy) = self.frame.to_display(user_dir.0, user_dir.1);
        let (dx, dy) = (dx - ox, dy - oy);
        let len = dx.hypot(dy);
        if !(len.is_finite() && len > 1e-12) {
            return;
        }
        let dir = (dx / len, dy / len);
        let stroke = matches!(t.render_mode, 1 | 5);
        let colour = rgb(if stroke { &st.stroke } else { &st.fill });
        let font_id = self.font_id(font);
        let page = self.area;
        if !self.take(v.glyphs.len().saturating_mul(size_of::<Raw>())) {
            return;
        }
        self.raws.reserve(v.glyphs.len());
        for g in v.glyphs {
            let text = clean(char_text(font, g.code, g.source.len));
            if text.is_empty() {
                continue;
            }
            let quad = g.quad.map(|(x, y)| self.frame.to_display(x, y));
            let bb = bbox_of(&quad);
            if bb.x1 < page.x0 || bb.x0 > page.x1 || bb.y1 < page.y0 || bb.y0 > page.y1 {
                continue;
            }
            let seq = self.raws.len();
            self.raws.push(Raw {
                text,
                quad,
                origin: self.frame.to_display(g.origin.0, g.origin.1),
                next: self.frame.to_display(g.next.0, g.next.1),
                dir,
                size,
                font: font_id,
                colour,
                vertical: font.vertical,
                seq,
                synthetic: false,
                stands_in: false,
            });
        }
    }

    /// Replace the characters since the section started with its text
    /// (`/ActualText`); without characters, put the text where the section
    /// drew, else at the pen.
    fn replace(&mut self, m: Marked) {
        let text = clean(m.text);
        if text.is_empty() || !self.take(text.len()) {
            self.raws.truncate(m.start);
            return;
        }
        if m.start >= self.raws.len() {
            self.raws.truncate(m.start);
            // Text standing in for hidden content is hidden with it.
            if m.hid && m.drawn.is_none() {
                return;
            }
            self.place(text, m.drawn, m.pen, m.size);
            return;
        }
        let group = self.raws.split_off(m.start);
        let Some(first) = group.first() else { return };
        let d = first.dir;
        let n = normal(d);
        let (mut a, mut b) = (
            (f64::INFINITY, f64::NEG_INFINITY),
            (f64::INFINITY, f64::NEG_INFINITY),
        );
        for r in &group {
            for p in r.quad {
                let (u, w) = (dot(p, d), dot(p, n));
                a = (a.0.min(u), a.1.max(u));
                b = (b.0.min(w), b.1.max(w));
            }
        }
        let mut merged = first.clone();
        merged.text = text;
        merged.quad = frame_quad(d, a, b);
        if let Some(last) = group.last() {
            merged.next = last.next;
        }
        self.raws.push(merged);
    }

    /// Text with no glyphs of its own: upright, over what the section drew
    /// (as high as it is, at most as wide as the text needs), else a line
    /// at the pen.
    fn place(&mut self, text: String, drawn: Option<Rect>, pen: (f64, f64), size: f64) {
        let (a, b, size) = match drawn.and_then(|r| r.intersect(&self.area)) {
            Some(r) if r.y1 - r.y0 > 0.5 => (
                (r.x0, r.x1.max(r.x0 + 0.5)),
                (r.y0, r.y1),
                (r.y1 - r.y0).min(r.x1 - r.x0).max(1.0),
            ),
            _ => {
                let size = if size > 0.5 { size } else { 10.0 };
                let w = size * 0.5 * text.chars().count() as f64;
                ((pen.0, pen.0 + w), (pen.1 - size, pen.1), size)
            }
        };
        if !(a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite()) {
            return;
        }
        let d = (1.0, 0.0);
        let font = match self.fonts.iter().position(|f| f.name.is_empty()) {
            Some(i) => i,
            None => {
                self.fonts.push(TextFont {
                    name: "".into(),
                    style: FontStyle::default(),
                });
                self.fonts.len().saturating_sub(1)
            }
        };
        let seq = self.raws.len();
        self.raws.push(Raw {
            text,
            quad: frame_quad(d, a, b),
            origin: (a.0, b.1),
            next: (a.1, b.1),
            dir: d,
            size,
            font,
            colour: 0,
            vertical: false,
            seq,
            synthetic: false,
            stands_in: true,
        });
    }
}

/// The text a code shows: the font's Unicode mapping, else for a simple or
/// Type 3 font a printable ASCII code as itself (what generators that give
/// glyphs private names usually mean), else U+FFFD.
fn char_text(font: &Font, code: u32, len: usize) -> String {
    if let Some(t) = font.unicode_len(code, len) {
        return t;
    }
    match u8::try_from(code) {
        Ok(b @ 0x20..=0x7E) if font.kind != crate::font::FontKind::Composite => {
            char::from(b).to_string()
        }
        _ => "\u{FFFD}".into(),
    }
}

fn dict_of<'a>(doc: &'a Document, o: Option<&'a Object>) -> Option<&'a Dict> {
    doc.resolve(o?).ok()?.as_dict()
}

/// The dictionary of the XObject a `Do` draws.
fn x_object<'a>(doc: &'a Document, v: &Visit<'a>) -> Option<&'a Dict> {
    let Some(Object::Name(n)) = v.op.operands().first() else {
        return None;
    };
    let all = dict_of(doc, v.resources?.get(b"XObject"))?;
    dict_of(doc, all.get(n.as_bytes()))
}

/// A `BDC`'s property list (inline, or named in the stream's
/// `/Properties`).
fn property_list(doc: &Document, v: &Visit<'_>) -> Option<Dict> {
    match v.op.operands().get(1)? {
        Object::Dict(d) => Some(d.clone()),
        Object::Name(n) => {
            let res: &Dict = v.resources?;
            let all = match doc.resolve(res.get(b"Properties")?).ok()? {
                Object::Dict(d) => d,
                _ => return None,
            };
            match doc.resolve(all.get(n.as_bytes())?).ok()? {
                Object::Dict(d) => Some(d.clone()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Text as extraction keeps it: tabs and line breaks become spaces, other
/// control characters go.
fn clean(s: String) -> String {
    if !s.chars().any(char::is_control) {
        return s;
    }
    s.chars()
        .filter_map(|c| match c {
            '\t' | '\n' | '\r' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// A colour as `0xRRGGBB`, by component count.
fn rgb(c: &crate::content::Colour) -> u32 {
    if c.pattern.is_some() {
        return 0;
    }
    let comp = |i: usize| c.components.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
    let (r, g, b) = match c.components.len() {
        1 => (comp(0), comp(0), comp(0)),
        3 => (comp(0), comp(1), comp(2)),
        4 => {
            let k = 1.0 - comp(3);
            (
                (1.0 - comp(0)) * k,
                (1.0 - comp(1)) * k,
                (1.0 - comp(2)) * k,
            )
        }
        _ => (0.0, 0.0, 0.0),
    };
    let byte = |v: f64| (v * 255.0).round() as u32;
    (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

// ---------------------------------------------------------------------
// Step 2: fake bold.

/// Characters bucketed by 4 pt cell: an open-addressing table from a cell
/// to the newest character in it, and each character's older neighbour in
/// the same cell (D202).
struct CellGrid {
    /// `(cell key, newest character + 1)`, 0 for an empty slot.
    slots: Vec<(i64, u32)>,
    mask: usize,
    /// Per character: the one before it in its cell, +1 (0 for none).
    older: Vec<u32>,
}

impl CellGrid {
    fn new(n: usize) -> CellGrid {
        let size = n.saturating_mul(2).max(8).next_power_of_two();
        CellGrid {
            slots: vec![(0, 0); size],
            mask: size.saturating_sub(1),
            older: vec![0; n],
        }
    }

    fn slot(&self, key: i64) -> usize {
        // Fibonacci hashing: the top bits of a multiplicative product.
        let h = (key as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 20;
        (h as usize) & self.mask
    }

    /// The newest character in cell `key`, +1 (0 for none).
    fn head(&self, key: i64) -> u32 {
        let mut i = self.slot(key);
        loop {
            match self.slots.get(i) {
                Some(&(k, h)) if h != 0 => {
                    if k == key {
                        return h;
                    }
                    i = i.wrapping_add(1) & self.mask;
                }
                _ => return 0,
            }
        }
    }

    /// Add character `idx` to cell `key`.
    fn insert(&mut self, key: i64, idx: usize) {
        let mut i = self.slot(key);
        let me = u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX);
        loop {
            match self.slots.get_mut(i) {
                Some(slot) if slot.1 != 0 && slot.0 != key => {
                    i = i.wrapping_add(1) & self.mask;
                }
                Some(slot) => {
                    if let Some(o) = self.older.get_mut(idx) {
                        *o = slot.1;
                    }
                    *slot = (key, me);
                    return;
                }
                None => return,
            }
        }
    }
}

/// Drop characters drawn again within an eighth of their size of an
/// earlier one with the same text and size, written the same way along:
/// text with a negative font size runs backwards over what was drawn
/// before it, and only by chance on a letter that is the same (D204).
/// Which characters stay: [`build_lines`] leaves out the others as it
/// makes lines, so the characters aren't gathered into a list again (D208).
#[inline(never)]
fn dedupe_flags(raws: &[Raw]) -> Vec<bool> {
    // Characters bucketed by 4 pt cell (x cell × 2^22 + y cell); each
    // character looks at the earlier kept ones in its 3 × 3 cells. A kept
    // character goes into the table when it's reached, so the table only
    // holds earlier ones and nothing is sorted (D202).
    const CELL: f64 = 4.0;
    const ROW: i64 = 4_194_304;
    let cell = |v: f64| (v / CELL).floor().clamp(-1e6, 1e6) as i64;
    let mut grid = CellGrid::new(raws.len());
    let mut keep = vec![false; raws.len()];
    for (i, r) in raws.iter().enumerate() {
        // A position that isn't a number matches nothing, and nothing
        // matches it.
        if r.origin.0.is_nan() || r.origin.1.is_nan() {
            if let Some(k) = keep.get_mut(i) {
                *k = true;
            }
            continue;
        }
        let tol = (r.size * 0.125).min(CELL);
        let (cx, cy) = (cell(r.origin.0), cell(r.origin.1));
        let space = r.is_space();
        // Only cells the tolerance reaches can hold a copy; the margin
        // covers the rounding of the differences compared below, so this
        // finds everything the 3 × 3 cells around the character would.
        let reach = |v: f64| {
            let m = tol * 1.001 + if v.is_finite() { v.abs() * 1e-12 } else { 0.0 } + 1e-9;
            (cell(v - m), cell(v + m))
        };
        let ((x0, x1), (y0, y1)) = (reach(r.origin.0), reach(r.origin.1));
        let dup = !space
            && (x0..=x1).any(|gx| {
                (y0..=y1).any(|gy| {
                    let key = gx.saturating_mul(ROW).saturating_add(gy);
                    let mut at = grid.head(key);
                    while at != 0 {
                        let j = (at as usize).saturating_sub(1);
                        if let Some(o) = raws.get(j)
                            && o.text == r.text
                            && dot(o.dir, r.dir) > 0.0
                            && (o.origin.0 - r.origin.0).abs() <= tol
                            && (o.origin.1 - r.origin.1).abs() <= tol
                            && (o.size - r.size).abs() <= r.size * 0.1
                        {
                            return true;
                        }
                        at = grid.older.get(j).copied().unwrap_or(0);
                    }
                    false
                })
            });
        if let Some(k) = keep.get_mut(i) {
            *k = !dup;
        }
        if !dup && !space {
            grid.insert(cx.saturating_mul(ROW).saturating_add(cy), i);
        }
    }
    keep
}

// ---------------------------------------------------------------------
// Step 3: lines.

#[derive(Debug, Clone)]
struct Line {
    chars: Vec<Raw>,
    dir: (f64, f64),
    vertical: bool,
    /// Baseline of the first character, across the direction.
    base: f64,
    /// Largest size.
    size: f64,
    start: f64,
    end: f64,
    seq: usize,
}

impl Line {
    /// A line that starts with `r`, not yet holding it.
    fn head(r: &Raw) -> Line {
        let (start, end) = r.span();
        Line {
            dir: r.dir,
            vertical: r.vertical,
            base: r.base(),
            size: r.size,
            start,
            end,
            seq: r.seq,
            chars: Vec::new(),
        }
    }

    /// Take `r` into the line's measures, not yet into its characters.
    fn note(&mut self, r: &Raw) {
        let (s, e) = r.span();
        self.start = self.start.min(s);
        self.end = self.end.max(e);
        self.size = self.size.max(r.size);
        self.seq = self.seq.min(r.seq);
    }

    fn push(&mut self, r: Raw) {
        self.note(&r);
        self.chars.push(r);
    }

    /// Extent across the direction (ascent to descent).
    #[inline(never)]
    fn across(&self) -> (f64, f64) {
        let n = normal(self.dir);
        self.chars
            .iter()
            .flat_map(|c| c.quad)
            .map(|p| dot(p, n))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            })
    }
}

fn same_dir(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 0.02 && (a.1 - b.1).abs() < 0.02
}

/// Lines from characters in content order: a character joins the line
/// before it if it has the same direction, sits within half a size of its
/// baseline, and moves forward: it starts no more than half a size before
/// the line's end, or (for fonts whose widths are wrong, so boxes overlap)
/// a tenth of a size after the previous character's start. A forward gap
/// of any width is a tab stop or a table cell on the same line.
#[inline(never)]
fn build_lines(raws: Vec<Raw>, keep: Option<Vec<bool>>) -> Vec<Line> {
    let kept = |i: usize| {
        keep.as_ref()
            .is_none_or(|k| k.get(i).copied().unwrap_or(false))
    };
    // Lines are runs of the characters that stay: find where each ends
    // from the characters alone, then fill each with exactly its own (D208).
    let mut heads: Vec<(Line, usize)> = Vec::new();
    let mut prev = f64::INFINITY;
    for (_, r) in raws.iter().enumerate().filter(|(i, _)| kept(*i)) {
        let (s, _) = r.span();
        if let Some((l, n)) = heads.last_mut() {
            let size = l.size.max(r.size);
            // Accents sit above or below the letters they mark.
            let reach = if accent(r).is_some() { 1.0 } else { 0.5 };
            if same_dir(l.dir, r.dir)
                && l.vertical == r.vertical
                && (r.base() - l.base).abs() < reach * size
                && (s >= l.end - 0.5 * size || s >= prev + 0.1 * size)
            {
                l.note(r);
                *n = n.saturating_add(1);
                prev = s;
                continue;
            }
        }
        heads.push((Line::head(r), 1));
        prev = s;
    }
    let mut chars = raws
        .into_iter()
        .enumerate()
        .filter_map(|(i, r)| kept(i).then_some(r));
    heads
        .into_iter()
        .map(|(mut l, n)| {
            l.chars.reserve_exact(n);
            l.chars.extend(chars.by_ref().take(n));
            l
        })
        .collect()
}

/// Join pieces of one baseline drawn out of order: lines of the same
/// direction whose baselines are within a fifth of a size, and that follow
/// each other with a gap of at most [`MERGE_GAP`] sizes (less than a
/// column gutter) and an overlap of at most a quarter size. Once `budget`
/// characters have been examined, no more pieces are interleaved.
#[inline(never)]
fn merge_lines(lines: Vec<Line>, mut budget: usize) -> Vec<Line> {
    let mut groups: Vec<Vec<Line>> = Vec::new();
    for l in lines {
        match groups.iter_mut().find(|g| {
            g.first()
                .is_some_and(|f| same_dir(f.dir, l.dir) && f.vertical == l.vertical)
        }) {
            Some(g) => g.push(l),
            None => groups.push(vec![l]),
        }
    }
    let mut out: Vec<Line> = Vec::new();
    for group in groups {
        let group = sorted(group, |l| l.base);
        // Clusters of nearly equal baselines.
        let mut clusters: Vec<Vec<Line>> = Vec::new();
        for l in group {
            match clusters.last_mut() {
                Some(c)
                    if c.first()
                        .is_some_and(|f| (l.base - f.base).abs() < 0.2 * f.size.max(l.size)) =>
                {
                    c.push(l);
                }
                _ => clusters.push(vec![l]),
            }
        }
        for c in clusters {
            if c.len() == 1 {
                out.extend(c);
                continue;
            }
            let c = sorted(c, |l| l.start);
            let mut merged: Vec<Line> = Vec::new();
            for l in c {
                if let Some(m) = merged.last_mut() {
                    let size = m.size.max(l.size);
                    let follows =
                        l.start >= m.end - 0.25 * size && l.start <= m.end + MERGE_GAP * size;
                    // Labels drawn into the gaps of a line (a scale bar's
                    // "0  100  200", then "50"): interleave by position.
                    let fits = !follows && l.start < m.end && {
                        let cost = m.chars.len().saturating_add(l.chars.len());
                        let left = budget.checked_sub(cost);
                        budget = left.unwrap_or(0);
                        left.is_some() && interleaves(m, &l)
                    };
                    if follows || fits {
                        let base = m.base;
                        for ch in l.chars {
                            m.push(ch);
                        }
                        m.base = base;
                        if fits {
                            m.chars = sorted(std::mem::take(&mut m.chars), |r| r.span().0);
                        }
                        continue;
                    }
                }
                merged.push(l);
            }
            out.append(&mut merged);
        }
    }
    sorted(out, |l| l.seq as f64)
}

/// `items` in ascending order of `key`, stable.
fn sorted<T>(items: Vec<T>, key: impl Fn(&T) -> f64) -> Vec<T> {
    let keys: Vec<f64> = items.iter().map(key).collect();
    permute(items, &keys)
}

/// `items` in ascending order of `keys` (one per item), stable. Generic
/// over the items only, so each element type is one instantiation.
#[inline(never)]
fn permute<T>(items: Vec<T>, keys: &[f64]) -> Vec<T> {
    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    order_of(keys)
        .into_iter()
        .filter_map(|i| slots.get_mut(i).and_then(Option::take))
        .collect()
}

/// True if no character of `b` overlaps a character of `a` along the
/// line (by more than a quarter of the narrower one), so `b`'s characters
/// sit in `a`'s gaps.
#[inline(never)]
fn interleaves(a: &Line, b: &Line) -> bool {
    // Every non-space span of both lines, in order along the line: no two
    // neighbours may overlap by more than a quarter of the narrower one.
    let spans: Vec<(f64, f64)> = a
        .chars
        .iter()
        .chain(&b.chars)
        .filter(|c| !c.is_space())
        .map(Raw::span)
        .collect();
    let starts: Vec<f64> = spans.iter().map(|s| s.0).collect();
    let order = order_of(&starts);
    order.windows(2).all(|w| {
        let (Some(&(s0, e0)), Some(&(s1, e1))) = (
            w.first().and_then(|i| spans.get(*i)),
            w.get(1).and_then(|i| spans.get(*i)),
        ) else {
            return true;
        };
        e0.min(e1) - s1.max(s0) <= 0.25 * (e0 - s0).min(e1 - s1).max(0.0)
    })
}

/// A spacing accent as its combining form (`˜` → U+0303), or a
/// combining mark as itself.
fn combining(c: char) -> Option<char> {
    Some(match c {
        '\u{0300}'..='\u{036F}' => c,
        '`' => '\u{0300}',
        '\u{00B4}' => '\u{0301}',
        '\u{02C6}' | '^' => '\u{0302}',
        '\u{02DC}' | '~' => '\u{0303}',
        '\u{00AF}' | '\u{02C9}' => '\u{0304}',
        '\u{02D8}' => '\u{0306}',
        '\u{02D9}' => '\u{0307}',
        '\u{00A8}' => '\u{0308}',
        '\u{02DA}' => '\u{030A}',
        '\u{02DD}' => '\u{030B}',
        '\u{02C7}' => '\u{030C}',
        '\u{00B8}' => '\u{0327}',
        '\u{02DB}' => '\u{0328}',
        _ => return None,
    })
}

/// The accent a raw character is, if it is one character with a
/// combining form.
fn accent(r: &Raw) -> Option<char> {
    let mut it = r.text.chars();
    match (it.next(), it.next()) {
        (Some(c), None) => combining(c),
        _ => None,
    }
}

/// Whether `c` is a Hebrew point or accent, or an Arabic vowel mark.
fn point(c: char) -> bool {
    matches!(c, '\u{0591}'..='\u{05BD}' | '\u{05BF}' | '\u{05C1}' | '\u{05C2}' | '\u{05C4}'
        | '\u{05C5}' | '\u{05C7}' | '\u{0610}'..='\u{061A}' | '\u{064B}'..='\u{065F}' | '\u{0670}'
        | '\u{06D6}'..='\u{06DC}' | '\u{06DF}'..='\u{06E4}' | '\u{06E7}' | '\u{06E8}'
        | '\u{06EA}'..='\u{06ED}')
}

/// What a raw character adds to the letter it is drawn over: an accent, or
/// Hebrew or Arabic points. `Some("")` is a space without width: some files
/// give that as the text of a point.
fn mark(r: &Raw) -> Option<String> {
    if let Some(c) = accent(r) {
        return Some(c.into());
    }
    let (s, e) = r.span();
    if r.is_space() {
        return (e - s < 0.01 * r.size && !r.stands_in).then(String::new);
    }
    r.text.chars().all(point).then(|| r.text.clone())
}

/// Put marks drawn over (or under) a letter after that letter, as combining
/// marks: TeX draws `\tilde a` as a raised `˜` and an `a`. A mark goes to
/// the next letter or else the previous one, if its centre lies within that
/// letter's span; others stay as they are.
#[inline(never)]
fn attach_marks(line: &mut Line) {
    let mut out: Vec<Raw> = Vec::with_capacity(line.chars.len());
    let mut marks: Vec<(Raw, String)> = Vec::new();
    for mut r in std::mem::take(&mut line.chars) {
        if let Some(m) = mark(&r) {
            marks.push((r, m));
            continue;
        }
        place_marks(&mut marks, &mut out, Some(&mut r));
        out.push(r);
    }
    place_marks(&mut marks, &mut out, None);
    line.chars = out;
}

/// Give each of `marks`, drawn after `out` and before `next`, to its letter.
fn place_marks(marks: &mut Vec<(Raw, String)>, out: &mut Vec<Raw>, mut next: Option<&mut Raw>) {
    let over = |mark: &Raw, b: &Raw, before: f64| {
        let (s, e) = mark.span();
        let centre = (s + e) / 2.0;
        let (s, e) = b.span();
        // A space at a letter's edge is a space.
        let edge = if mark.is_space() { 0.05 * b.size } else { 0.0 };
        !b.is_space() && centre >= s + edge - before && centre <= e - edge
    };
    let last = out.len().checked_sub(1);
    let mut points: Vec<String> = Vec::new();
    for (r, m) in marks.drain(..) {
        let is_point = m.starts_with(point);
        // One at the edge of two letters is the next one's, as text is laid out.
        let before = if is_point { 0.15 * r.size } else { 0.0 };
        if let Some(n) = next.as_deref_mut().filter(|n| over(&r, n, before)) {
            if is_point {
                points.push(m);
            } else {
                n.text.push_str(&m);
            }
        } else if let Some(p) = last
            .and_then(|i| out.get_mut(i))
            .filter(|p| over(&r, p, 0.0))
        {
            p.text.push_str(&m);
        } else {
            out.push(r);
        }
    }
    // Right-to-left, those before their letter come last one first.
    if let Some(n) = next {
        n.text.extend(points.into_iter().rev());
    }
}

/// The characters of a line, in reading-order input (D208): each glyph's
/// characters ([`split_chars`]), with a synthetic space between two
/// characters that are further apart than [`SPACE_GAP`] of their size.
/// Horizontal gaps are measured between boxes. Vertical ones are measured
/// from where the first glyph's advance ends to the second's origin: a
/// vertical box spans the font's ascent to descent, which can be well
/// short of the advance (`/W2`, `/DW2`), and the difference isn't a space.
/// `glyph[i]` is the glyph character `i` came from, a space counting as
/// one.
#[inline(never)]
fn line_chars(line: &Line, keep_ligatures: bool) -> (Vec<TextChar>, Vec<usize>) {
    let n = normal(line.dir);
    let mut chars: Vec<TextChar> = Vec::with_capacity(line.chars.len());
    // The glyph each character came from: a glyph whose text is several
    // characters (a ligature, or a whole word in one glyph) already holds
    // them in reading order.
    let mut glyph: Vec<usize> = Vec::with_capacity(line.chars.len());
    let mut prev: Option<(&Raw, bool)> = None;
    let mut g = 0usize;
    for r in &line.chars {
        let space = r.is_space();
        if let Some((prev, prev_space)) = prev
            && !prev_space
            && !space
        {
            let (end, start) = if prev.vertical && r.vertical {
                (dot(prev.next, line.dir), dot(r.origin, line.dir))
            } else {
                (prev.span().1, r.span().0)
            };
            let size = prev.size.max(r.size);
            if start - end > SPACE_GAP * size || prev.stands_in || r.stands_in {
                let across = prev
                    .quad
                    .iter()
                    .map(|p| dot(*p, n))
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                        (lo.min(v), hi.max(v))
                    });
                let b = prev.base();
                chars.push(TextChar {
                    c: ' ',
                    quad: frame_quad(line.dir, (end, start), across),
                    origin: (end * line.dir.0 + b * n.0, end * line.dir.1 + b * n.1),
                    size: prev.size,
                    font: prev.font,
                    colour: prev.colour,
                    synthetic: true,
                });
                glyph.resize(chars.len(), g);
                g = g.saturating_add(1);
            }
        }
        split_chars(r, keep_ligatures, &mut chars);
        glyph.resize(chars.len(), g);
        g = g.saturating_add(1);
        prev = Some((r, space));
    }
    (chars, glyph)
}

// ---------------------------------------------------------------------
// Step 4: blocks.

#[derive(Debug, Clone)]
struct Block {
    lines: Vec<Line>,
    dir: (f64, f64),
    vertical: bool,
    seq: usize,
    /// Extent of the lines along the direction.
    start: f64,
    end: f64,
}

impl Block {
    /// The block's extent in its direction's frame: `(x0, y0, x1, y1)`
    /// with x along the lines and y towards the next line.
    #[inline(never)]
    fn frame_rect(&self) -> (f64, f64, f64, f64) {
        let (mut x0, mut y0, mut x1, mut y1) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for l in &self.lines {
            let (a, b) = l.across();
            x0 = x0.min(l.start);
            x1 = x1.max(l.end);
            y0 = y0.min(a);
            y1 = y1.max(b);
        }
        (x0, y0, x1, y1)
    }
}

/// Blocks from lines in content order: a line joins the block before it
/// if it has the same direction, its baseline is below the block's last
/// line by at most two sizes, its size is within a quarter of that line's,
/// and it overlaps the block along the direction.
#[inline(never)]
fn build_blocks(lines: Vec<Line>) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    for l in lines {
        if let Some(b) = blocks.last_mut()
            && let Some(last) = b.lines.last()
            && same_dir(b.dir, l.dir)
            && b.vertical == l.vertical
        {
            let step = l.base - last.base;
            let ratio = l.size / last.size;
            if step > 0.0
                && step <= 2.0 * last.size.max(l.size)
                && (0.8..=1.25).contains(&ratio)
                && l.start < b.end
                && l.end > b.start
            {
                b.start = b.start.min(l.start);
                b.end = b.end.max(l.end);
                b.lines.push(l);
                continue;
            }
        }
        blocks.push(Block {
            dir: l.dir,
            vertical: l.vertical,
            seq: l.seq,
            start: l.start,
            end: l.end,
            lines: vec![l],
        });
    }
    blocks
}

// ---------------------------------------------------------------------
// Step 5: reading order.

/// Order blocks: each writing direction separately (the one with most
/// characters first), by [`cut_order`].
#[inline(never)]
fn order_blocks(blocks: Vec<Block>) -> Vec<Block> {
    let mut groups: Vec<((f64, f64), Vec<Block>)> = Vec::new();
    for b in blocks {
        match groups.iter_mut().find(|(d, _)| same_dir(*d, b.dir)) {
            Some((_, g)) => g.push(b),
            None => groups.push((b.dir, vec![b])),
        }
    }
    let chars = |g: &[Block]| -> usize {
        g.iter()
            .flat_map(|b| &b.lines)
            .map(|l| l.chars.len())
            .fold(0usize, usize::saturating_add)
    };
    let groups = sorted(groups, |g| -(chars(&g.1) as f64));
    let mut out = Vec::new();
    let mut budget = CUT_BUDGET;
    for (_, g) in groups {
        let rects: Vec<Geom> = g
            .iter()
            .map(|b| {
                let (x0, y0, x1, y1) = b.frame_rect();
                Geom {
                    x0,
                    y0,
                    x1,
                    y1,
                    lines: b.lines.len(),
                    seq: b.seq,
                }
            })
            .collect();
        let order = cut_order(&rects, (0..g.len()).collect(), 0, &mut budget);
        let mut slots: Vec<Option<Block>> = g.into_iter().map(Some).collect();
        for i in order {
            if let Some(b) = slots.get_mut(i).and_then(Option::take) {
                out.push(b);
            }
        }
        out.extend(slots.into_iter().flatten());
    }
    out
}

#[derive(Debug, Clone, Copy)]
struct Geom {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    lines: usize,
    seq: usize,
}

/// Split `ids` at gaps along x (columns) or y (bands), in order.
fn split(rects: &[Geom], ids: &[usize], across: bool) -> Vec<Vec<usize>> {
    let lo = |g: &Geom| if across { g.y0 } else { g.x0 };
    let hi = |g: &Geom| if across { g.y1 } else { g.x1 };
    let keys: Vec<f64> = ids
        .iter()
        .map(|i| rects.get(*i).map_or(f64::INFINITY, lo))
        .collect();
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut reach = f64::NEG_INFINITY;
    for i in permute(ids.to_vec(), &keys) {
        let Some(g) = rects.get(i) else { continue };
        match out.last_mut() {
            Some(cur) if lo(g) < reach => cur.push(i),
            _ => out.push(vec![i]),
        }
        reach = reach.max(hi(g));
    }
    out
}

/// XY-cut reading order. Columns are taken first when a gap along x
/// separates paragraphs (blocks of two or more lines) on at least two
/// sides; otherwise the top band is peeled off and the rest cut again. A
/// band that can't be cut further reads left to right by columns, or in
/// content order. So does all that is left once `budget` blocks have been
/// cut.
fn cut_order(rects: &[Geom], ids: Vec<usize>, depth: usize, budget: &mut usize) -> Vec<usize> {
    let by_seq = |ids: Vec<usize>| {
        sorted(ids, |i| {
            rects.get(*i).map_or(f64::INFINITY, |g| g.seq as f64)
        })
    };
    if ids.len() <= 1 || depth > 32 {
        return by_seq(ids);
    }
    let total = ids.len();
    let mut out = Vec::with_capacity(total);
    let mut rest = ids;
    while !rest.is_empty() {
        // Cut twice: into columns and into bands.
        let Some(left) = budget.checked_sub(rest.len().saturating_mul(2)) else {
            *budget = 0;
            out.extend(by_seq(rest));
            break;
        };
        *budget = left;
        let cols = split(rects, &rest, false);
        let paragraphs = cols
            .iter()
            .filter(|c| {
                c.iter()
                    .any(|i| rects.get(*i).is_some_and(|g| g.lines >= 2))
            })
            .count();
        if cols.len() > 1 && paragraphs >= 2 {
            for c in cols {
                out.extend(cut_order(rects, c, depth.saturating_add(1), budget));
            }
            break;
        }
        let mut bands = split(rects, &rest, true).into_iter();
        let band = bands.next().unwrap_or_default();
        rest = bands.flatten().collect();
        if band.len() == total {
            // No cut along y anywhere: columns if any, else content order.
            if cols.len() > 1 {
                for c in cols {
                    out.extend(cut_order(rects, c, depth.saturating_add(1), budget));
                }
            } else {
                out.extend(by_seq(band));
            }
            break;
        }
        out.extend(cut_order(rects, band, depth.saturating_add(1), budget));
    }
    out
}

// ---------------------------------------------------------------------
// Output.

#[inline(never)]
fn finish_block(b: Block, opts: &TextOptions) -> TextBlock {
    let mut lines: Vec<TextLine> = Vec::with_capacity(b.lines.len());
    let mut block_box: Vec<(f64, f64)> = Vec::new();
    for mut l in sorted(b.lines, |l| l.base) {
        attach_marks(&mut l);
        let (mut chars, glyph) = line_chars(&l, opts.ligatures);
        if !l.vertical {
            reading_order(&mut chars, &glyph);
        }
        let mut corners: Vec<(f64, f64)> = Vec::with_capacity(chars.len().saturating_mul(4));
        for c in &chars {
            corners.extend_from_slice(&c.quad);
        }
        let bbox = bbox_of(&corners);
        block_box.extend_from_slice(&[(bbox.x0, bbox.y0), (bbox.x1, bbox.y1)]);
        lines.push(TextLine {
            bbox,
            dir: l.dir,
            vertical: l.vertical,
            chars,
        });
    }
    TextBlock {
        bbox: bbox_of(&block_box),
        lines,
    }
}

/// Put a line's characters in reading order (they come in visual order,
/// left to right), when it has right-to-left letters. `glyph[i]` is the
/// glyph character `i` came from: a glyph's text is already in reading
/// order, so the characters of one glyph that reordering leaves side by
/// side go back to the order they were written in.
fn reading_order(chars: &mut Vec<TextChar>, glyph: &[usize]) {
    if !chars.iter().any(|c| c.c as u32 >= 0x590) {
        return;
    }
    let text: Vec<char> = chars.iter().map(|c| c.c).collect();
    if let Some(mut order) = bidi::logical_order(&text) {
        for run in order.chunk_by_mut(|a, b| glyph.get(*a) == glyph.get(*b)) {
            if run.len() < 2 {
                continue;
            }
            let keys: Vec<f64> = run.iter().map(|i| *i as f64).collect();
            let old = run.to_vec();
            for (slot, i) in run.iter_mut().zip(order_of(&keys)) {
                *slot = old.get(i).copied().unwrap_or(*slot);
            }
        }
        let mut slots: Vec<Option<TextChar>> =
            std::mem::take(chars).into_iter().map(Some).collect();
        chars.extend(
            order
                .into_iter()
                .filter_map(|i| slots.get_mut(i).and_then(Option::take)),
        );
    }
}

/// Arabic Presentation Forms-A and -B: glyph variants of letters.
fn arabic_form(c: char) -> bool {
    matches!(c, '\u{FB50}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFE}')
}

/// Spell out a ligature character.
fn ligature(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        '\u{FB05}' | '\u{FB06}' => "st",
        _ => return None,
    })
}

/// One [`TextChar`] per character of a raw glyph's text, sharing its quad
/// in equal parts along the direction, right-to-left letters from its far
/// end. A combining mark shares the quad of the character before it.
#[inline(never)]
fn split_chars(r: &Raw, keep_ligatures: bool, out: &mut Vec<TextChar>) {
    let mut it = r.text.chars();
    if let (Some(c), None) = (it.next(), it.next())
        && (keep_ligatures || ligature(c).is_none())
        && !arabic_form(c)
    {
        out.push(TextChar {
            c,
            quad: r.quad,
            origin: r.origin,
            size: r.size,
            font: r.font,
            colour: r.colour,
            synthetic: r.synthetic,
        });
        return;
    }
    let mut text = String::new();
    for c in r.text.chars() {
        if let Some(s) = ligature(c).filter(|_| !keep_ligatures) {
            text.push_str(s);
        } else if arabic_form(c)
            && let Some(letters) = crate::saslprep::compat_decomposition(c)
        {
            // A presentation form (isolated, initial, medial, final, or a
            // ligature such as lam-alef) is the letter or letters it
            // stands for, in reading order. An isolated mark decomposes to
            // a space and the mark.
            text.extend(letters.into_iter().skip_while(|c| *c == ' '));
        } else {
            text.push(c);
        }
    }
    let is_mark = |c: char| matches!(c, '\u{0300}'..='\u{036F}') || point(c);
    let n = text.chars().filter(|c| !is_mark(*c)).count().max(1);
    let lerp =
        |a: (f64, f64), b: (f64, f64), t: f64| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    let [p0, p1, p2, p3] = r.quad;
    let step = 1.0 / n as f64;
    let backwards = !r.vertical && text.chars().next().is_some_and(bidi::right_to_left);
    let mut slot = 0usize;
    for c in text.chars() {
        if is_mark(c)
            && slot > 0
            && let Some(prev) = out.last()
        {
            let mut m = prev.clone();
            m.c = c;
            out.push(m);
            continue;
        }
        slot = slot.saturating_add(1);
        let place = if backwards {
            n.saturating_sub(slot)
        } else {
            slot.saturating_sub(1)
        };
        let (a, b) = (place as f64 * step, (place as f64 + 1.0) * step);
        let quad = if n == 1 {
            r.quad
        } else {
            [
                lerp(p0, p1, a),
                lerp(p0, p1, b),
                lerp(p3, p2, b),
                lerp(p3, p2, a),
            ]
        };
        let shift = (quad[0].0 - p0.0, quad[0].1 - p0.1);
        out.push(TextChar {
            c,
            quad,
            origin: (r.origin.0 + shift.0, r.origin.1 + shift.1),
            size: r.size,
            font: r.font,
            colour: r.colour,
            synthetic: r.synthetic,
        });
    }
}

// ---------------------------------------------------------------------
// JSON.

/// A JSON string literal.
fn json_str(out: &mut String, s: &str) {
    use std::fmt::Write;
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 || matches!(c, '\u{2028}' | '\u{2029}') => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A number with at most three decimals (no `-0`, no exponent). Written
/// with integer arithmetic: float formatting would add 15 KB to the WASM.
fn json_num(out: &mut String, v: f64) {
    use std::fmt::Write;
    let m = (v * 1000.0).round();
    let n = if m.is_finite() && m.abs() < 9e15 {
        m as i64
    } else {
        0
    };
    if n < 0 {
        out.push('-');
    }
    let a = n.unsigned_abs();
    let _ = write!(out, "{}", a.checked_div(1000).unwrap_or(0));
    let mut frac = a.checked_rem(1000).unwrap_or(0);
    if frac != 0 {
        out.push('.');
        let mut div: u64 = 100;
        while frac != 0 {
            let (Some(d), Some(r)) = (frac.checked_div(div), frac.checked_rem(div)) else {
                break;
            };
            out.push(char::from(
                b'0'.saturating_add(u8::try_from(d).unwrap_or(0)),
            ));
            frac = r;
            div = div.checked_div(10).unwrap_or(0);
        }
    }
}

fn json_nums(out: &mut String, vs: &[f64]) {
    out.push('[');
    for (i, v) in vs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_num(out, *v);
    }
    out.push(']');
}

fn json_rect(out: &mut String, r: &Rect) {
    json_nums(out, &[r.x0, r.y0, r.x1, r.y1]);
}

impl TextPage {
    /// The page as JSON:
    ///
    /// ```text
    /// {"width":w,"height":h,"blocks":[{"bbox":[x0,y0,x1,y1],"lines":[
    ///   {"bbox":[…],"dir":[dx,dy],"vertical":false,"text":"…","spans":[
    ///     {"font":"Name","bold":b,"italic":b,"mono":b,"serif":b,
    ///      "size":s,"color":"#rrggbb","text":"…",
    ///      "chars":[{"c":"H","quad":[x0,y0,x1,y1,x2,y2,x3,y3],
    ///                "origin":[x,y],"synthetic":false}]}]}]}]}
    /// ```
    ///
    /// A span is a run of characters with one font, size and colour.
    /// `chars` is present only when `chars` is true. Numbers have at most
    /// three decimals.
    pub fn to_json(&self, chars: bool) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        out.push_str("{\"width\":");
        json_num(&mut out, self.width);
        out.push_str(",\"height\":");
        json_num(&mut out, self.height);
        out.push_str(",\"blocks\":[");
        for (bi, b) in self.blocks.iter().enumerate() {
            if bi > 0 {
                out.push(',');
            }
            out.push_str("{\"bbox\":");
            json_rect(&mut out, &b.bbox);
            out.push_str(",\"lines\":[");
            for (li, l) in b.lines.iter().enumerate() {
                if li > 0 {
                    out.push(',');
                }
                out.push_str("{\"bbox\":");
                json_rect(&mut out, &l.bbox);
                out.push_str(",\"dir\":");
                json_nums(&mut out, &[l.dir.0, l.dir.1]);
                let _ = write!(out, ",\"vertical\":{},\"text\":", l.vertical);
                json_str(&mut out, &l.text());
                out.push_str(",\"spans\":[");
                for (si, span) in spans(&l.chars).enumerate() {
                    if si > 0 {
                        out.push(',');
                    }
                    let Some(first) = span.first() else { continue };
                    let font = self.fonts.get(first.font);
                    out.push_str("{\"font\":");
                    json_str(&mut out, font.map_or("", |f| &f.name));
                    let st = font.map(|f| f.style).unwrap_or_default();
                    let _ = write!(
                        out,
                        ",\"bold\":{},\"italic\":{},\"mono\":{},\"serif\":{},\"size\":",
                        st.bold, st.italic, st.mono, st.serif
                    );
                    json_num(&mut out, first.size);
                    let _ = write!(
                        out,
                        ",\"color\":\"#{:06x}\",\"text\":",
                        first.colour & 0xFF_FFFF
                    );
                    json_str(&mut out, &span.iter().map(|c| c.c).collect::<String>());
                    if chars {
                        out.push_str(",\"chars\":[");
                        for (ci, c) in span.iter().enumerate() {
                            if ci > 0 {
                                out.push(',');
                            }
                            out.push_str("{\"c\":");
                            let mut buf = [0u8; 4];
                            json_str(&mut out, c.c.encode_utf8(&mut buf));
                            out.push_str(",\"quad\":");
                            let [a, b2, c2, d] = c.quad;
                            json_nums(&mut out, &[a.0, a.1, b2.0, b2.1, c2.0, c2.1, d.0, d.1]);
                            out.push_str(",\"origin\":");
                            json_nums(&mut out, &[c.origin.0, c.origin.1]);
                            let _ = write!(out, ",\"synthetic\":{}}}", c.synthetic);
                        }
                        out.push(']');
                    }
                    out.push('}');
                }
                out.push_str("]}");
            }
            out.push_str("]}");
        }
        out.push_str("]}");
        out
    }
}

/// Runs of characters with the same font, size and colour.
fn spans(chars: &[TextChar]) -> impl Iterator<Item = &[TextChar]> {
    chars
        .chunk_by(|a, b| a.font == b.font && (a.size - b.size).abs() < 0.01 && a.colour == b.colour)
}

#[cfg(test)]
mod dedupe_tests {
    use super::*;

    /// The sort-based version `dedupe` replaced (D202), as the reference.
    fn dedupe_sorted(raws: Vec<Raw>) -> Vec<Raw> {
        const CELL: f64 = 4.0;
        const ROW: f64 = 4_194_304.0;
        let cell = |v: f64| (v / CELL).floor().clamp(-1e6, 1e6);
        let keys: Vec<f64> = raws
            .iter()
            .map(|r| cell(r.origin.0) * ROW + cell(r.origin.1))
            .collect();
        let order = order_of(&keys);
        let sorted_keys: Vec<f64> = order.iter().map(|i| keys[*i]).collect();
        let mut keep = vec![false; raws.len()];
        for (i, r) in raws.iter().enumerate() {
            let tol = (r.size * 0.125).min(CELL);
            let (cx, cy) = (cell(r.origin.0), cell(r.origin.1));
            let dup = !r.is_space()
                && [-1.0, 0.0, 1.0].iter().any(|dx| {
                    let lo = (cx + dx) * ROW + cy - 1.0;
                    let start = sorted_keys.partition_point(|k| *k < lo);
                    sorted_keys[start..]
                        .iter()
                        .zip(&order[start..])
                        .take_while(|(k, _)| **k <= lo + 2.0)
                        .any(|(_, &j)| {
                            j < i
                                && keep[j]
                                && raws[j].text == r.text
                                && dot(raws[j].dir, r.dir) > 0.0
                                && (raws[j].origin.0 - r.origin.0).abs() <= tol
                                && (raws[j].origin.1 - r.origin.1).abs() <= tol
                                && (raws[j].size - r.size).abs() <= r.size * 0.1
                        })
                });
            keep[i] = !dup;
        }
        raws.into_iter()
            .zip(keep)
            .filter_map(|(r, k)| k.then_some(r))
            .collect()
    }

    /// The characters that stay, as `dedupe` returned them before D208.
    fn dedupe(raws: Vec<Raw>) -> Vec<Raw> {
        let keep = dedupe_flags(&raws);
        raws.into_iter()
            .zip(keep)
            .filter_map(|(r, k)| k.then_some(r))
            .collect()
    }

    fn raw(text: &str, x: f64, y: f64, size: f64, seq: usize) -> Raw {
        Raw {
            text: text.into(),
            quad: [(x, y); 4],
            origin: (x, y),
            next: (x, y),
            dir: (1.0, 0.0),
            size,
            font: 0,
            colour: 0,
            vertical: false,
            seq,
            synthetic: false,
            stands_in: false,
        }
    }

    /// With the budget spent, what is left to cut keeps content order.
    #[test]
    fn reading_order_stops_cutting_when_the_budget_is_spent() {
        // Eight bands, drawn bottom to top.
        let rects: Vec<Geom> = (0..8)
            .map(|i| Geom {
                x0: 0.0,
                y0: f64::from(70 - 10 * i),
                x1: 9.0,
                y1: f64::from(75 - 10 * i),
                lines: 1,
                seq: i as usize,
            })
            .collect();
        let order = |mut budget| cut_order(&rects, (0..8).collect(), 0, &mut budget);
        assert_eq!(order(CUT_BUDGET), [7, 6, 5, 4, 3, 2, 1, 0]);
        assert_eq!(order(0), [0, 1, 2, 3, 4, 5, 6, 7]);
        // Two bands peeled: 16 and 14 ids cut.
        assert_eq!(order(30), [7, 6, 0, 1, 2, 3, 4, 5]);
    }

    /// Pieces drawn into the gap of a line are interleaved only while the
    /// budget lasts.
    #[test]
    fn interleaving_stops_when_the_budget_is_spent() {
        let glyph = |x: f64, seq: usize| Raw {
            quad: [(x, 0.0), (x + 5.0, 0.0), (x + 5.0, 9.0), (x, 9.0)],
            next: (x + 5.0, 0.0),
            ..raw("a", x, 0.0, 10.0, seq)
        };
        let lines = |budget| {
            let raws = [0.0, 200.0, 150.0, 100.0, 50.0]
                .iter()
                .enumerate()
                .map(|(i, x)| glyph(*x, i))
                .collect();
            merge_lines(build_lines(raws, None), budget)
                .iter()
                .map(|l| l.chars.len())
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(MERGE_BUDGET), [5]);
        assert_eq!(lines(0), [2, 1, 1, 1]);
        // Enough for the first piece (3 characters) only.
        assert_eq!(lines(3), [3, 1, 1]);
    }

    #[test]
    fn dedupe_matches_the_sorted_version() {
        let mut x: u32 = 0x2468_ace1;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let texts = ["a", "b", " ", "ab", "é"];
        for n in [0usize, 1, 2, 50, 700, 3000] {
            let raws: Vec<Raw> = (0..n)
                .map(|i| {
                    // A few clusters, so neighbours and copies are common,
                    // including positions on cell borders and far away.
                    let base = f64::from(next() % 12) * 4.0;
                    let jitter = f64::from(next() % 5) * 0.3 - 0.6;
                    let (px, py) = match next() % 40 {
                        0 => (f64::NAN, base),
                        1 => (base, f64::NAN),
                        2 => (f64::INFINITY, base),
                        3 => (1e9, -1e9),
                        _ => (base + jitter, f64::from(next() % 3) * 4.0 + jitter),
                    };
                    let size = [8.0, 9.0, 12.0][(next() % 3) as usize];
                    let mut r = raw(texts[(next() % 5) as usize], px, py, size, i);
                    if next() % 4 == 0 {
                        r.dir = (-1.0, 0.0);
                    }
                    r
                })
                .collect();
            let want: Vec<usize> = dedupe_sorted(raws.clone()).iter().map(|r| r.seq).collect();
            let got: Vec<usize> = dedupe(raws).iter().map(|r| r.seq).collect();
            assert_eq!(got, want, "n = {n}");
            if n >= 700 {
                assert!(got.len() < n, "some characters are copies");
            }
        }
    }

    #[test]
    fn a_character_the_other_way_along_is_not_a_copy() {
        let mut back = raw("o", 10.0, 10.0, 10.0, 1);
        back.dir = (-1.0, 0.0);
        let kept = dedupe(vec![
            raw("o", 10.0, 10.0, 10.0, 0),
            back,
            raw("o", 10.5, 10.0, 10.0, 2),
        ]);
        let seqs: Vec<usize> = kept.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, [0, 1]);
    }
}

/// The lines and characters as they were made before D208, as the
/// reference for the passes that were fused.
#[cfg(test)]
mod fusion_tests {
    use super::*;

    fn raw(text: &str, x: f64, y: f64, size: f64, seq: usize) -> Raw {
        Raw {
            text: text.into(),
            quad: frame_quad((1.0, 0.0), (x, x + size * 0.5), (y - size, y)),
            origin: (x, y),
            next: (x + size * 0.5, y),
            dir: (1.0, 0.0),
            size,
            font: seq % 3,
            colour: (seq % 5) as u32,
            vertical: false,
            seq,
            synthetic: false,
            stands_in: false,
        }
    }

    /// `build_lines` before D208: a line grown a character at a time.
    fn build_lines_pushing(raws: Vec<Raw>) -> Vec<Line> {
        let new = |r: Raw| {
            let mut l = Line::head(&r);
            l.chars.push(r);
            l
        };
        let mut lines: Vec<Line> = Vec::new();
        for r in raws {
            if let Some(l) = lines.last_mut() {
                let size = l.size.max(r.size);
                let (s, _) = r.span();
                let prev = l.chars.last().map_or(f64::INFINITY, |p| p.span().0);
                let reach = if accent(&r).is_some() { 1.0 } else { 0.5 };
                if same_dir(l.dir, r.dir)
                    && l.vertical == r.vertical
                    && (r.base() - l.base).abs() < reach * size
                    && (s >= l.end - 0.5 * size || s >= prev + 0.1 * size)
                {
                    l.push(r);
                    continue;
                }
            }
            lines.push(new(r));
        }
        lines
    }

    /// `add_spaces` and `split_chars` before D208: the line's characters
    /// with spaces between them, then each one split.
    fn spaced_then_split(line: &Line, ligatures: bool) -> (Vec<TextChar>, Vec<usize>) {
        let n = normal(line.dir);
        let mut out: Vec<Raw> = Vec::new();
        for r in line.chars.iter().cloned() {
            if let Some(prev) = out.last()
                && !prev.is_space()
                && !r.is_space()
            {
                let (end, start) = if prev.vertical && r.vertical {
                    (dot(prev.next, line.dir), dot(r.origin, line.dir))
                } else {
                    (prev.span().1, r.span().0)
                };
                let size = prev.size.max(r.size);
                if start - end > SPACE_GAP * size || prev.stands_in || r.stands_in {
                    let across = prev
                        .quad
                        .iter()
                        .map(|p| dot(*p, n))
                        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                            (lo.min(v), hi.max(v))
                        });
                    let mut sp = prev.clone();
                    sp.text = " ".into();
                    sp.quad = frame_quad(line.dir, (end, start), across);
                    sp.origin = {
                        let (d, b) = (line.dir, prev.base());
                        (end * d.0 + b * n.0, end * d.1 + b * n.1)
                    };
                    sp.synthetic = true;
                    out.push(sp);
                }
            }
            out.push(r);
        }
        let mut chars = Vec::new();
        let mut glyph = Vec::new();
        for (g, r) in out.iter().enumerate() {
            split_chars(r, ligatures, &mut chars);
            glyph.resize(chars.len(), g);
        }
        (chars, glyph)
    }

    fn random_raws(seed: u32, n: usize) -> Vec<Raw> {
        let mut x = seed;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let texts = [
            "a", "b", " ", "ab", "\u{FB01}", "\u{0303}", "~", "\u{FEE1}", "é",
        ];
        let mut pen = 0.0f64;
        let mut base = 100.0f64;
        (0..n)
            .map(|i| {
                let size = [8.0, 10.0, 12.0][(next() % 3) as usize];
                match next() % 9 {
                    0 => pen += size * 3.0,
                    1 => {
                        base += size * 1.5;
                        pen = 0.0;
                    }
                    2 => pen -= size,
                    _ => {}
                }
                let text = texts[(next() % 9) as usize];
                let mut r = raw(text, pen, base + f64::from(next() % 3) * 0.2, size, i);
                pen += size * 0.5;
                match next() % 12 {
                    0 => r.stands_in = true,
                    1 => r.dir = (0.0, 1.0),
                    2 => r.vertical = true,
                    _ => {}
                }
                r
            })
            .collect()
    }

    fn same_lines(a: &[Line], b: &[Line]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(p, q)| {
                p.dir == q.dir
                    && p.vertical == q.vertical
                    && p.base.to_bits() == q.base.to_bits()
                    && p.size.to_bits() == q.size.to_bits()
                    && p.start.to_bits() == q.start.to_bits()
                    && p.end.to_bits() == q.end.to_bits()
                    && p.seq == q.seq
                    && p.chars.len() == q.chars.len()
                    && p.chars.iter().zip(&q.chars).all(|(u, v)| u.seq == v.seq)
            })
    }

    /// Lines made from the characters that stay are the lines made from
    /// the list of them, with exactly the room they need.
    #[test]
    fn lines_made_without_the_list_are_the_lines_of_it() {
        for (seed, n) in [(1u32, 0usize), (7, 1), (99, 40), (12345, 600), (777, 3000)] {
            let raws = random_raws(seed, n);
            let keep = dedupe_flags(&raws);
            let list: Vec<Raw> = raws
                .iter()
                .zip(&keep)
                .filter(|(_, k)| **k)
                .map(|(r, _)| r.clone())
                .collect();
            let want = build_lines_pushing(list);
            let got = build_lines(raws.clone(), Some(keep));
            assert!(same_lines(&got, &want), "seed {seed}");
            assert!(got.iter().all(|l| l.chars.capacity() == l.chars.len()));
            // Without `dedupe`, all of them.
            let all = build_lines_pushing(raws.clone());
            assert!(same_lines(&build_lines(raws, None), &all), "seed {seed}");
        }
    }

    /// Spaces and split characters made in one pass are the ones the two
    /// passes made, with the glyph of each.
    #[test]
    fn characters_made_in_one_pass_are_those_of_two() {
        let (mut spaces, mut lines) = (0usize, 0usize);
        for (seed, n) in [(3u32, 1usize), (5, 30), (11, 400), (2024, 2500)] {
            let raws = random_raws(seed, n);
            for line in build_lines_pushing(raws) {
                lines += 1;
                for ligatures in [true, false] {
                    let (want, want_glyph) = spaced_then_split(&line, ligatures);
                    let (got, got_glyph) = line_chars(&line, ligatures);
                    assert_eq!(got, want, "seed {seed}");
                    assert_eq!(got_glyph, want_glyph, "seed {seed}");
                    spaces += got.iter().filter(|c| c.synthetic).count();
                }
            }
        }
        assert!(
            lines > 100 && spaces > 100,
            "{lines} lines, {spaces} spaces"
        );
    }
}
