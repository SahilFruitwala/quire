//! Finding barcodes in gray images and pages.
//!
//! `rxing` misses small symbols on a large busy page, so the image is
//! first searched for blobs of dark cells, at three cell sizes, and each
//! blob is decoded on its own. What no blob gave is left for one pass over
//! the whole image.

use std::collections::HashSet;
use std::num::NonZeroUsize;

use rxing::common::HybridBinarizer;
use rxing::helpers::detect_multiple_in_luma_with_hints;
use rxing::{
    BarcodeFormat, BinaryBitmap, DecodeHints, Luma8LuminanceSource, MultiUseMultiFormatReader,
    RXingResult, Reader,
};

use super::{BarcodeKind, guard};
use crate::content::Rect;
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::ObjId;
use crate::render::{PixelFormat, RenderOptions};

/// Most pixels [`read_barcodes`] takes.
const MAX_PIXELS: u64 = 64_000_000;
/// Longest side [`Document::page_barcodes`] renders, in pixels.
const MAX_PAGE_SIDE: f64 = 5_000.0;
/// Pixels below this are dark.
const DARK: u8 = 128;
/// Cell sizes of the blob search, finest first.
const CELLS: [NonZeroUsize; 3] = match (
    NonZeroUsize::new(8),
    NonZeroUsize::new(16),
    NonZeroUsize::new(32),
) {
    (Some(a), Some(b), Some(c)) => [a, b, c],
    _ => [NonZeroUsize::MIN; 3],
};
/// White put around a blob before decoding it.
const MARGIN: usize = 16;

/// Options for [`read_barcodes`] and [`Document::page_barcodes`].
#[derive(Debug, Clone, PartialEq)]
pub struct BarcodeReadOptions {
    /// Kinds to look for; empty for all. An EAN-13 number starting with 0
    /// is reported as UPC-A when both are looked for.
    pub kinds: Vec<BarcodeKind>,
    /// Resolution [`Document::page_barcodes`] renders at, 36 to 600; 200 by
    /// default.
    pub dpi: f64,
    /// Layers [`Document::page_barcodes`] shows or hides, as
    /// [`RenderOptions::layers`]; empty by default.
    pub layers: Vec<(ObjId, bool)>,
    /// Most barcodes returned; 256 by default.
    pub max: usize,
}

impl Default for BarcodeReadOptions {
    fn default() -> Self {
        BarcodeReadOptions {
            kinds: Vec::new(),
            dpi: 200.0,
            layers: Vec::new(),
            max: 256,
        }
    }
}

/// A barcode found by [`read_barcodes`] or [`Document::page_barcodes`].
#[derive(Debug, Clone, PartialEq)]
pub struct FoundBarcode {
    pub kind: BarcodeKind,
    pub text: String,
    /// Where it is: a bounding box, approximate.
    pub rect: Rect,
}

fn bad(message: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, message.to_owned())
}

fn check_options(opts: &BarcodeReadOptions) -> Result<()> {
    if (36.0..=600.0).contains(&opts.dpi) {
        Ok(())
    } else {
        Err(bad("dpi must be between 36 and 600"))
    }
}

/// Find the barcodes in a gray image of `width` × `height` pixels, row by
/// row, one byte a pixel (0 black). Rects are in pixels. Results are sorted
/// top to bottom, then left to right.
pub fn read_barcodes(
    gray: &[u8],
    width: u32,
    height: u32,
    opts: &BarcodeReadOptions,
) -> Result<Vec<FoundBarcode>> {
    check_options(opts)?;
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > MAX_PIXELS {
        return Err(bad("image is too large (at most 64 million pixels)"));
    }
    if usize::try_from(pixels) != Ok(gray.len()) {
        return Err(bad("image data must be width × height bytes"));
    }
    if gray.is_empty() {
        return Ok(Vec::new());
    }
    let (width, height) = (width as usize, height as usize);
    let page = Gray {
        pixels: gray,
        width,
        height,
    };
    let kinds: &[BarcodeKind] = if opts.kinds.is_empty() {
        BarcodeKind::ALL
    } else {
        &opts.kinds
    };
    let formats: HashSet<BarcodeFormat> = kinds.iter().map(|k| k.format()).collect();
    let mut found: Vec<FoundBarcode> = Vec::new();

    // Blobs that decode are painted out of this copy.
    let mut rest = gray.to_vec();
    let mut tried: Vec<Area> = Vec::new();
    for cell in CELLS {
        let blobs = blobs(
            &Gray {
                pixels: &rest,
                width,
                height,
            },
            cell,
        );
        for blob in blobs {
            let near = cell.get().saturating_mul(2);
            if tried.iter().any(|t| t.is_near(&blob, near)) {
                continue;
            }
            tried.push(blob);
            let (pixels, w, h) = Gray {
                pixels: &rest,
                width,
                height,
            }
            .crop(blob);
            let crop = Gray {
                pixels: &pixels,
                width: w,
                height: h,
            };
            let results = scan(&crop, &formats);
            if results.is_empty() {
                continue;
            }
            let alone = (results.len() == 1).then_some(blob);
            for result in &results {
                // Crop coordinates to page coordinates.
                let shift = |v: f32, start: usize| v + start as f32 - MARGIN as f32;
                let points: Vec<(f32, f32)> = result
                    .getPoints()
                    .iter()
                    .map(|p| (shift(p.x, blob.x0), shift(p.y, blob.y0)))
                    .collect();
                keep(&mut found, &page, result, &points, alone);
            }
            blank(&mut rest, width, blob);
        }
    }
    let whole = Gray {
        pixels: &rest,
        width,
        height,
    };
    for result in &scan(&whole, &formats) {
        let points: Vec<(f32, f32)> = result.getPoints().iter().map(|p| (p.x, p.y)).collect();
        keep(&mut found, &page, result, &points, None);
    }

    found.sort_by(|a, b| {
        (a.rect.y0.total_cmp(&b.rect.y0)).then_with(|| a.rect.x0.total_cmp(&b.rect.x0))
    });
    found.truncate(opts.max);
    Ok(found)
}

impl Document {
    /// Find the barcodes on page `index` (0-based), annotations included,
    /// by rendering it in gray at [`BarcodeReadOptions::dpi`] (less for a
    /// page that would be over 5,000 pixels on its longer side). Rects are
    /// in points of the page as shown, origin top left, as
    /// [`Document::draw`] takes them.
    pub fn page_barcodes(
        &self,
        index: usize,
        opts: &BarcodeReadOptions,
    ) -> Result<Vec<FoundBarcode>> {
        check_options(opts)?;
        let info = self.page_info(index)?;
        let scale = (opts.dpi / 72.0).min(MAX_PAGE_SIDE / info.width.max(info.height));
        let render = RenderOptions {
            scale,
            format: PixelFormat::Gray,
            layers: opts.layers.clone(),
            ..RenderOptions::default()
        };
        let image = self.render_page(index, &render)?;
        let mut found = read_barcodes(&image.data, image.width, image.height, opts)?;
        for barcode in &mut found {
            let r = barcode.rect;
            barcode.rect = Rect::new(r.x0 / scale, r.y0 / scale, r.x1 / scale, r.y1 / scale);
        }
        Ok(found)
    }
}

/// A block of pixels, `x1` and `y1` excluded.
#[derive(Debug, Clone, Copy)]
struct Area {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Area {
    fn is_near(&self, o: &Area, by: usize) -> bool {
        self.x0.abs_diff(o.x0) <= by
            && self.y0.abs_diff(o.y0) <= by
            && self.x1.abs_diff(o.x1) <= by
            && self.y1.abs_diff(o.y1) <= by
    }
}

/// A gray image; `pixels` is `width` × `height`.
struct Gray<'a> {
    pixels: &'a [u8],
    width: usize,
    height: usize,
}

impl Gray<'_> {
    /// Whether the pixel `along` a scan line and `across` from it is dark.
    /// Scan lines are rows, or columns if `upright`.
    fn dark(&self, upright: bool, along: usize, across: usize) -> bool {
        self.pixel(upright, along, across) < DARK
    }

    /// The pixel at (`along`, `across`); white outside.
    fn pixel(&self, upright: bool, along: usize, across: usize) -> u8 {
        let (x, y) = if upright {
            (across, along)
        } else {
            (along, across)
        };
        if x >= self.width || y >= self.height {
            return u8::MAX;
        }
        let at = y.saturating_mul(self.width).saturating_add(x);
        self.pixels.get(at).copied().unwrap_or(u8::MAX)
    }

    /// The box of the dark pixels in `area`: a blob's box is in whole
    /// cells.
    fn dark_box(&self, area: Area) -> Option<Rect> {
        let mut found: Option<Rect> = None;
        for y in area.y0..area.y1.min(self.height) {
            for x in area.x0..area.x1.min(self.width) {
                if !self.dark(false, x, y) {
                    continue;
                }
                let (x0, y0) = (x as f64, y as f64);
                let (x1, y1) = (x0 + 1.0, y0 + 1.0);
                match &mut found {
                    Some(r) => {
                        r.include(x0, y0);
                        r.include(x1, y1);
                    }
                    None => found = Some(Rect::new(x0, y0, x1, y1)),
                }
            }
        }
        found
    }

    /// The pixels of `area` inside a white margin, and their dimensions.
    fn crop(&self, area: Area) -> (Vec<u8>, usize, usize) {
        let w = area.x1.saturating_sub(area.x0);
        let h = area.y1.saturating_sub(area.y0);
        let margins = MARGIN.saturating_mul(2);
        let (width, height) = (w.saturating_add(margins), h.saturating_add(margins));
        let mut out = vec![u8::MAX; width.saturating_mul(height)];
        let rows = self.pixels.chunks_exact(self.width.max(1)).skip(area.y0);
        let into = out.chunks_exact_mut(width).skip(MARGIN);
        for (from, to) in rows.take(h).zip(into) {
            if let (Some(from), Some(to)) = (
                from.get(area.x0..area.x1),
                to.get_mut(MARGIN..MARGIN.saturating_add(w)),
            ) {
                to.copy_from_slice(from);
            }
        }
        (out, width, height)
    }
}

fn blank(pixels: &mut [u8], width: usize, area: Area) {
    let rows = pixels.chunks_exact_mut(width.max(1)).skip(area.y0);
    for row in rows.take(area.y1.saturating_sub(area.y0)) {
        if let Some(row) = row.get_mut(area.x0..area.x1) {
            row.fill(u8::MAX);
        }
    }
}

/// The boxes around connected groups of `cell`-sized cells that have a
/// dark pixel, leaving out those too small, thin or sparse for a barcode.
fn blobs(image: &Gray<'_>, cell: NonZeroUsize) -> Vec<Area> {
    let size = cell.get();
    let columns = image.width.div_ceil(size);
    let Some(columns) = NonZeroUsize::new(columns) else {
        return Vec::new();
    };
    let rows = image.height.div_ceil(size);
    let mut on = vec![false; columns.get().saturating_mul(rows)];
    for (y, row) in image.pixels.chunks_exact(image.width.max(1)).enumerate() {
        let cells = on.chunks_exact_mut(columns.get()).nth(y / cell);
        for (on, pixels) in cells.into_iter().flatten().zip(row.chunks(size)) {
            *on |= pixels.iter().any(|&p| p < DARK);
        }
    }

    let mut blobs = Vec::new();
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
            let lowest = y.saturating_add(1).min(rows.saturating_sub(1));
            let rightmost = x.saturating_add(1).min(columns.get().saturating_sub(1));
            for ny in y.saturating_sub(1)..=lowest {
                for nx in x.saturating_sub(1)..=rightmost {
                    let next = ny.saturating_mul(columns.get()).saturating_add(nx);
                    if on.get_mut(next).is_some_and(std::mem::take) {
                        stack.push(next);
                    }
                }
            }
        }
        let wide = x1.saturating_sub(x0).saturating_add(1);
        let high = y1.saturating_sub(y0).saturating_add(1);
        let short = wide.min(high).saturating_mul(size);
        let long = wide.max(high).saturating_mul(size);
        let thin = short < 40 && long.saturating_mul(2) > short.saturating_mul(5);
        // Under 30 % of the box's cells: rules and frames, not a symbol.
        let sparse = count.saturating_mul(10) < wide.saturating_mul(high).saturating_mul(3);
        if short < 24 || thin || sparse {
            continue;
        }
        blobs.push(Area {
            x0: x0.saturating_mul(size),
            y0: y0.saturating_mul(size),
            x1: x1.saturating_add(1).saturating_mul(size).min(image.width),
            y1: y1.saturating_add(1).saturating_mul(size).min(image.height),
        });
    }
    blobs
}

fn hints(formats: HashSet<BarcodeFormat>) -> DecodeHints {
    DecodeHints {
        TryHarder: Some(true),
        AlsoInverted: Some(false),
        ReturnCodabarStartEnd: Some(true),
        PossibleFormats: Some(formats),
        ..DecodeHints::default()
    }
}

/// The barcodes `rxing` finds in `image`, one of each kind and text, and
/// without the linear ones a second scan line doesn't bear out.
fn scan(image: &Gray<'_>, formats: &HashSet<BarcodeFormat>) -> Vec<RXingResult> {
    let (Ok(width), Ok(height)) = (u32::try_from(image.width), u32::try_from(image.height)) else {
        return Vec::new();
    };
    let results = guard(|| {
        let mut hints = hints(formats.clone());
        detect_multiple_in_luma_with_hints(image.pixels.to_vec(), width, height, &mut hints)
    })
    .and_then(std::result::Result::ok)
    .unwrap_or_default();
    let mut kept: Vec<RXingResult> = Vec::new();
    for result in results {
        let repeat = kept.iter().any(|k| {
            k.getBarcodeFormat() == result.getBarcodeFormat() && k.getText() == result.getText()
        });
        if !repeat && confirmed(image, &result) {
            kept.push(result);
        }
    }
    kept
}

/// Whether the two ends of a linear result's scan line run down the image
/// rather than across it.
fn is_upright(from: (f32, f32), to: (f32, f32)) -> bool {
    (from.0 - to.0).abs() < (from.1 - to.1).abs()
}

/// Text and bars of other things can decode as a short linear code on one
/// scan line. A real code reads the same a few pixels further on, so ask
/// that of a strip above or below. 2D codes have their own checks.
fn confirmed(image: &Gray<'_>, result: &RXingResult) -> bool {
    let format = *result.getBarcodeFormat();
    if BarcodeKind::from_format(format).is_none_or(|k| !k.is_linear()) {
        return true;
    }
    let points = result.getPoints();
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return false;
    };
    if points.len() < 2 {
        return false;
    }
    let upright = is_upright((first.x, first.y), (last.x, last.y));
    let (length, limit) = if upright {
        (image.height, image.width)
    } else {
        (image.width, image.height)
    };
    let line = if upright {
        (first.x + last.x) / 2.0
    } else {
        (first.y + last.y) / 2.0
    } as i64;
    [-14i64, 6].into_iter().any(|offset| {
        let at = |v: i64| usize::try_from(line.saturating_add(v).max(0)).unwrap_or(0);
        let start = at(offset);
        let end = at(offset.saturating_add(8)).min(limit);
        if start.saturating_add(4) > end {
            return false;
        }
        // Each line five times over: a block the binarizer can use.
        let mut strip = Vec::new();
        for across in start..end {
            for _ in 0..5 {
                strip.extend((0..length).map(|along| image.pixel(upright, along, across)));
            }
        }
        let height = end.saturating_sub(start).saturating_mul(5);
        decode_one(strip, length, height, format).as_deref() == Some(result.getText())
    })
}

/// The text of a barcode of `format` in the image, if there is one.
fn decode_one(
    pixels: Vec<u8>,
    width: usize,
    height: usize,
    format: BarcodeFormat,
) -> Option<String> {
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    guard(|| {
        let source = Luma8LuminanceSource::new(pixels, width, height).ok()?;
        let mut image = BinaryBitmap::new(HybridBinarizer::new(source));
        MultiUseMultiFormatReader::default()
            .decode_with_hints(&mut image, &hints(HashSet::from([format])))
            .ok()
            .map(|r| r.getText().to_owned())
    })?
}

/// Add `result`, whose points on the page are `points`, to `found`, unless
/// it was found there already. `blob` is the blob it was alone in.
fn keep(
    found: &mut Vec<FoundBarcode>,
    page: &Gray<'_>,
    result: &RXingResult,
    points: &[(f32, f32)],
    blob: Option<Area>,
) {
    let Some(kind) = BarcodeKind::from_format(*result.getBarcodeFormat()) else {
        return;
    };
    let rect = if kind.is_linear() {
        linear_rect(page, kind, points)
    } else {
        blob.and_then(|b| page.dark_box(b))
            .or_else(|| points_rect(page, points))
    };
    let rect = rect.unwrap_or_else(|| Rect::new(0.0, 0.0, page.width as f64, page.height as f64));
    let text = result.getText();
    let known = found
        .iter()
        .any(|f| f.kind == kind && f.text == text && f.rect.intersect(&rect).is_some());
    if !known {
        found.push(FoundBarcode {
            kind,
            text: text.to_owned(),
            rect,
        });
    }
}

fn points_rect(page: &Gray<'_>, points: &[(f32, f32)]) -> Option<Rect> {
    let clamp = |x: f32, y: f32| {
        (
            f64::from(x).clamp(0.0, page.width as f64),
            f64::from(y).clamp(0.0, page.height as f64),
        )
    };
    let (&(x, y), rest) = points.split_first()?;
    let (x, y) = clamp(x, y);
    let mut rect = Rect::new(x, y, x, y);
    for &(x, y) in rest {
        let (x, y) = clamp(x, y);
        rect.include(x, y);
    }
    Some(rect)
}

/// The bars on a scan line that are around `at`: dark runs, from the first
/// to the last, with no gap much wider than the widest of them before it.
/// (Code 39 and Codabar have no space wider than three of their narrowest
/// bars, and a quiet zone of ten.)
fn bar_run(
    page: &Gray<'_>,
    upright: bool,
    line: usize,
    length: usize,
    at: usize,
) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    // The group being built: its ends, and its widest dark run.
    let mut group: Option<(usize, usize, usize)> = None;
    let distance = |(from, to): (usize, usize)| from.saturating_sub(at).max(at.saturating_sub(to));
    let mut close = |(from, to, _): (usize, usize, usize)| {
        if best.is_none_or(|b| distance((from, to)) < distance(b)) {
            best = Some((from, to));
        }
    };
    let mut a = 0;
    while a < length {
        if !page.dark(upright, a, line) {
            a = a.saturating_add(1);
            continue;
        }
        let start = a;
        while a < length && page.dark(upright, a, line) {
            a = a.saturating_add(1);
        }
        let (end, width) = (a.saturating_sub(1), a.saturating_sub(start));
        group = Some(match group {
            Some((from, to, widest))
                if start.saturating_sub(to) <= widest.saturating_mul(3).saturating_add(2) =>
            {
                (from, end, widest.max(width))
            }
            other => {
                if let Some(done) = other {
                    close(done);
                }
                (start, end, width)
            }
        });
    }
    if let Some(done) = group {
        close(done);
    }
    best
}

/// From the ends of a linear code's scan line, the lines either side of it
/// that look the same (85 % of their pixels) are its bars.
fn linear_rect(page: &Gray<'_>, kind: BarcodeKind, points: &[(f32, f32)]) -> Option<Rect> {
    let (&first, &last) = (points.first()?, points.last()?);
    let upright = is_upright(first, last);
    let split = |p: (f32, f32)| if upright { (p.1, p.0) } else { (p.0, p.1) };
    let ((a0, c0), (a1, c1)) = (split(first), split(last));
    let (length, limit) = if upright {
        (page.height, page.width)
    } else {
        (page.width, page.height)
    };
    let index = |v: f32, len: usize| (v.max(0.0) as usize).min(len.saturating_sub(1));
    let line = index((c0 + c1) / 2.0, limit);
    // rxing puts the far end of these two in the wrong place, so their
    // bars are followed from the near one.
    let (from, to) = if matches!(kind, BarcodeKind::Code39 | BarcodeKind::Codabar) {
        bar_run(page, upright, line, length, index(a0, length))?
    } else {
        (index(a0.min(a1), length), index(a0.max(a1), length))
    };
    let span = to.saturating_sub(from).saturating_add(1);
    let reference: Vec<bool> = (from..=to).map(|a| page.dark(upright, a, line)).collect();
    let same = |across: usize| {
        let equal = (from..=to)
            .zip(&reference)
            .filter(|&(a, &dark)| page.dark(upright, a, across) == dark)
            .count();
        equal.saturating_mul(100) >= span.saturating_mul(85)
    };
    let mut low = line;
    while low > 0 && same(low.saturating_sub(1)) {
        low = low.saturating_sub(1);
    }
    let mut high = line;
    while high.saturating_add(1) < limit && same(high.saturating_add(1)) {
        high = high.saturating_add(1);
    }
    let (a0, a1) = (from as f64, to.saturating_add(1) as f64);
    let (c0, c1) = (low as f64, high.saturating_add(1) as f64);
    Some(if upright {
        Rect::new(c0, a0, c1, a1)
    } else {
        Rect::new(a0, c0, a1, c1)
    })
}
