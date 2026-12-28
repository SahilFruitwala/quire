//! Finding barcodes in gray images and pages.
//!
//! `rxing` misses small symbols on a large busy page, and its decoders are
//! slow to give up on text. So [`Grid`] looks for places that may hold a
//! code, and only those are decoded: first blobs of dark cells, joined at
//! several distances, then, for codes that touch text or a frame, or are
//! faint, the groups of cells that look like code and are still left.

use std::collections::{HashSet, VecDeque};
use std::num::NonZeroUsize;

use rxing::aztec::AztecReader;
use rxing::common::{BitMatrix, HybridBinarizer};
use rxing::datamatrix::DataMatrixReader;
use rxing::maxicode::MaxiCodeReader;
use rxing::oned::{MultiFormatOneDReader, OneDReader};
use rxing::pdf417::PDF417Reader;
use rxing::qrcode::QRCodeReader;
use rxing::qrcode::cpp_port::QrReader;
use rxing::{BarcodeFormat, BinaryBitmap, DecodeHints, Luma8LuminanceSource, RXingResult, Reader};

use super::locate::{Area, DARK, Grid, Lines, Totals};
use super::{BarcodeKind, guard, rule_out};
use crate::content::Rect;
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::ObjId;
use crate::render::{PixelFormat, RenderOptions};

/// Most pixels [`read_barcodes`] takes.
const MAX_PIXELS: u64 = 64_000_000;
/// Longest side [`Document::page_barcodes`] renders, in pixels.
const MAX_PAGE_SIDE: f64 = 5_000.0;
/// The blob searches: squares, in cells, and what each takes. Bars first,
/// at the size that mostly keeps a code whole: finer ones cut it up at its
/// wide spaces, and a piece takes far longer to give up on than a code to
/// read. Then finest first.
const SEARCHES: [(usize, Takes); 7] = [
    (4, Takes::Bars),
    (1, Takes::Any),
    (2, Takes::Any),
    (4, Takes::Any),
    // Keeps together the bars of a code with large modules.
    (8, Takes::Bars),
    (2, Takes::Faint),
    (8, Takes::Faint),
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Takes {
    Any,
    /// Only blobs that are mostly bars.
    Bars,
    /// Blobs of cells dark by their surroundings' threshold, mostly missed
    /// by the fixed one.
    Faint,
}

/// White put around an area before decoding it.
const MARGIN: usize = 16;
/// Most codes looked for in one area, and most of those the same as one
/// already found there.
const MAX_PER_AREA: usize = 64;
const MAX_REPEATS: usize = 2;
/// Most blobs decoded: a page of dots has any number.
const MAX_BLOBS: usize = 2048;
/// Fewest cells that look like code for a group of them to be decoded (a
/// code 40 pixels wide has about 9), and most groups decoded: a photo can
/// have hundreds.
const MIN_GROUP: usize = 8;
const MAX_GROUPS: usize = 64;
/// Most pixels of groups decoded, in images: groups can overlap.
const GROUPS_AREA: usize = 3;
/// Most times a linear reading a second line doesn't bear out is painted
/// over and the area read again.
const MAX_REJECTED: usize = 3;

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
    let kinds: &[BarcodeKind] = if opts.kinds.is_empty() {
        BarcodeKind::ALL
    } else {
        &opts.kinds
    };
    let mut search = Search {
        page: Gray {
            pixels: gray,
            width,
            height,
        },
        rest: gray.to_vec(),
        grid: Grid::new(gray, width, height),
        wanted: Wanted::new(kinds),
        found: Vec::new(),
        no_data_matrix: Vec::new(),
    };
    search.blobs();
    search.groups();
    let mut found = search.found;

    found.sort_by(|a, b| {
        (a.rect.y0.total_cmp(&b.rect.y0)).then_with(|| a.rect.x0.total_cmp(&b.rect.x0))
    });
    found.truncate(opts.max);
    Ok(found)
}

/// A barcode read in an area: `rxing`'s result, and where its points are in
/// the image.
type Read = (RXingResult, Vec<(f32, f32)>);

struct Search<'a> {
    page: Gray<'a>,
    /// The image with the codes found painted out.
    rest: Vec<u8>,
    grid: Grid,
    wanted: Wanted,
    found: Vec<FoundBarcode>,
    /// The blobs a Data Matrix was looked for in, and nothing found.
    no_data_matrix: Vec<Area>,
}

impl Search<'_> {
    /// Decode each blob of dark cells that looks like it holds a code. A
    /// code on its own is best cut out as its blob.
    fn blobs(&mut self) {
        let mut tried: Vec<Area> = Vec::new();
        for (size, takes) in SEARCHES {
            let Some(size) = NonZeroUsize::new(size) else {
                continue;
            };
            // Within two squares of one tried is the same again. Less for
            // the coarsest, whose squares are wider than many codes' gaps.
            let near = size.get().min(2).saturating_mul(16);
            let faint = takes == Takes::Faint;
            for blob in self.grid.blobs(size, faint) {
                let totals = self.grid.totals(blob);
                if tried.len() >= MAX_BLOBS
                    || tried.iter().any(|t| t.is_near(&blob, near))
                    || !totals.worth_decoding()
                    || takes == Takes::Bars && !totals.mostly_bars()
                    || faint && (!totals.mostly_faint() || (totals.seeds() as usize) < MIN_GROUP)
                {
                    continue;
                }
                tried.push(blob);
                let read = self.read_area(blob, false, false);
                if read.is_empty() {
                    if !totals.only_bars() {
                        self.no_data_matrix.push(blob);
                    }
                    continue;
                }
                let alone = (read.len() == 1).then_some(blob);
                for (result, points) in &read {
                    keep(&mut self.found, &self.page, result, points, alone);
                }
                self.grid.clear_on(blob);
                if !self.grid.totals(blob).worth_another() {
                    blank(&mut self.rest, self.page.width, blob);
                    self.grid.clear(blob);
                }
            }
        }
    }

    /// Decode each group of cells left that looks like code.
    fn groups(&mut self) {
        let whole = Area {
            x0: 0,
            y0: 0,
            x1: self.page.width,
            y1: self.page.height,
        };
        let mut groups = self.grid.seed_groups(whole);
        groups.retain(|&(_, count)| count >= MIN_GROUP);
        groups.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
        let mut queue: VecDeque<Area> = groups.into_iter().map(|(area, _)| area).collect();
        let mut pixels = self.page.pixels.len().saturating_mul(GROUPS_AREA);
        let mut left = MAX_GROUPS;
        while let Some(area) = queue.pop_front() {
            // Painted out since it was queued.
            let totals = self.grid.totals(area);
            if (totals.seeds() as usize) < MIN_GROUP || !totals.worth_another() {
                continue;
            }
            let size =
                (area.x1.saturating_sub(area.x0)).saturating_mul(area.y1.saturating_sub(area.y0));
            let (Some(now_left), Some(now_pixels)) =
                (left.checked_sub(1), pixels.checked_sub(size))
            else {
                break;
            };
            (left, pixels) = (now_left, now_pixels);
            // A group may be all there is of a code with large modules,
            // whose quiet zone is wider. It is taken from the image, not
            // added in white: a scan's paper isn't, and a linear reader
            // takes one shade from a whole line.
            let side = (area.x1.saturating_sub(area.x0)).max(area.y1.saturating_sub(area.y0));
            // Its search covers an area evenly, wherever the edges are, so in
            // a part of a blob it would find no more than in the blob. (The
            // others look harder at the middle.)
            let no_data_matrix = self.no_data_matrix.iter().any(|b| area.is_mostly_in(b));
            let read = self.read_area(self.page.grown(area, side / 8), true, no_data_matrix);
            if read.is_empty() {
                continue;
            }
            for (result, points) in &read {
                keep(&mut self.found, &self.page, result, points, None);
            }
            // What is left of the area, each part cut out on its own.
            let parts = self.grid.seed_groups(area).into_iter();
            queue.extend(
                parts
                    .filter(|&(part, count)| count >= MIN_GROUP && part != area)
                    .map(|(part, _)| part),
            );
        }
    }

    /// The image with the codes found painted out.
    fn rest(&self) -> Gray<'_> {
        Gray {
            pixels: &self.rest,
            width: self.page.width,
            height: self.page.height,
        }
    }

    /// Decode `area`, painting out each code found and reading again while
    /// what is left looks as if it may hold another. `cut` if the area's
    /// edges may run through things, unlike a blob's; `no_data_matrix` if
    /// none is there.
    fn read_area(&mut self, mut area: Area, mut cut: bool, no_data_matrix: bool) -> Vec<Read> {
        let mut margin = MARGIN;
        let (mut pixels, mut width, mut height) = self.rest().crop(area, margin);
        let mut read: Vec<Read> = Vec::new();
        let mut repeats = 0usize;
        // Whether this is another try for a linear code alone.
        let mut again = false;
        while read.len() < MAX_PER_AREA && repeats <= MAX_REPEATS {
            let image = Crop {
                gray: Gray {
                    pixels: &pixels,
                    width,
                    height,
                },
                whole: self.rest(),
                at: (area.x0, area.y0),
                cut,
                no_data_matrix,
                margin,
            };
            let totals = self.grid.totals(area);
            let Some((result, decoder)) = self.wanted.decode(&image, &totals, again) else {
                // A linear code wants white at its ends for some modules,
                // more than MARGIN if its modules are large, and is tried
                // once more with more. An area cut through things has had
                // pixels added already.
                let (wide, high) = (
                    area.x1.saturating_sub(area.x0),
                    area.y1.saturating_sub(area.y0),
                );
                let along = match totals.lines() {
                    Lines::Rows => wide,
                    Lines::Columns => high,
                    Lines::Both => wide.max(high),
                };
                if again || cut || !read.is_empty() || !totals.lopsided(25) {
                    break;
                }
                if totals.mostly_bars() {
                    // More white.
                    let wider = along.div_ceil(96).saturating_mul(8);
                    if wider <= margin {
                        break;
                    }
                    margin = wider;
                } else {
                    // Short bars have many changes down their ends too.
                    // These get the pixels around them, which on a scan are
                    // the paper's shade: an eighth, as UPC-E wants 6 modules
                    // of its 51.
                    area = self.page.grown(area, along.div_ceil(8));
                    cut = true;
                }
                (pixels, width, height) = self.rest().crop(area, margin);
                again = true;
                continue;
            };
            again = false;
            let in_crop: Vec<(f32, f32)> = result.getPoints().iter().map(|p| (p.x, p.y)).collect();
            let code = extent(&image.gray, *result.getBarcodeFormat(), decoder, &in_crop);
            // Crop coordinates to image coordinates.
            let shift = |v: f32, start: usize| v + start as f32 - margin as f32;
            let points = in_crop
                .iter()
                .map(|&(x, y)| (shift(x, area.x0), shift(y, area.y0)))
                .collect();
            let known = read.iter().any(|(r, _)| {
                r.getBarcodeFormat() == result.getBarcodeFormat() && r.getText() == result.getText()
            });
            if known {
                repeats = repeats.saturating_add(1);
            } else {
                read.push((result, points));
            }
            // Without knowing where it is, it can't be painted out.
            let Some(code) = code else {
                break;
            };
            blank(&mut pixels, width, code);
            let at = |v: usize, start: usize, end: usize| {
                v.saturating_add(start)
                    .saturating_sub(margin)
                    .clamp(start, end)
            };
            let code = Area {
                x0: at(code.x0, area.x0, area.x1),
                y0: at(code.y0, area.y0, area.y1),
                x1: at(code.x1, area.x0, area.x1),
                y1: at(code.y1, area.y0, area.y1),
            };
            blank(&mut self.rest, self.page.width, code);
            self.grid.clear(code);
            // A small part left is a bit of this code, or is better cut out
            // on its own, as a group.
            let left = self.grid.totals(area);
            if !left.worth_another() || left.is_scrap_of(&totals) {
                break;
            }
        }
        read
    }
}

/// Part of an image in a white margin, to decode.
struct Crop<'a> {
    gray: Gray<'a>,
    /// The image it was cut from, and the pixel its part starts at.
    whole: Gray<'a>,
    at: (usize, usize),
    /// Whether its edges may run through things, so that the white past
    /// them is not there in the image.
    cut: bool,
    /// Whether a Data Matrix was looked for here before.
    no_data_matrix: bool,
    /// The width of the white around it.
    margin: usize,
}

impl Crop<'_> {
    /// Whether a second scan line bears out this linear result, across the
    /// whole image or, if the crop's white margin is as good as the paper,
    /// in the crop. A row of a noisy scan can be split into dark and light
    /// better over one length than over the other. But where the crop cuts
    /// through things, the margin makes quiet zones that aren't there, and
    /// hatching would read as bars.
    fn confirms(&self, result: &RXingResult) -> bool {
        let points = result.getPoints();
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return false;
        };
        if points.len() < 2 {
            return false;
        }
        let ends = [(first.x, first.y), (last.x, last.y)];
        let shift = |v: f32, start: usize| v + start as f32 - self.margin as f32;
        let in_whole = ends.map(|(x, y)| (shift(x, self.at.0), shift(y, self.at.1)));
        let format = *result.getBarcodeFormat();
        !self.cut && confirmed(&self.gray, format, result.getText(), ends)
            || confirmed(&self.whole, format, result.getText(), in_whole)
    }
}

/// One of `rxing`'s readers, or two for one kind of code.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Decoder {
    /// All the linear kinds.
    Linear,
    /// QR, Micro QR and rMQR.
    Qr,
    /// QR only, by the older detector, which reads some the other can't.
    OldQr,
    DataMatrix,
    Pdf417,
    Aztec,
    MaxiCode,
}

/// The kinds looked for.
struct Wanted {
    linear: HashSet<BarcodeFormat>,
    /// The 2D decoders to run, the likeliest to be quick first.
    matrix: Vec<Decoder>,
    /// Every format wanted.
    formats: HashSet<BarcodeFormat>,
}

impl Wanted {
    fn new(kinds: &[BarcodeKind]) -> Wanted {
        let formats = |linear: bool| {
            kinds
                .iter()
                .filter(move |k| k.is_linear() == linear)
                .map(|k| k.format())
        };
        let has = |kind| kinds.contains(&kind);
        let qr = has(BarcodeKind::QrCode);
        let matrix = [
            (
                Decoder::Qr,
                qr || has(BarcodeKind::MicroQrCode) || has(BarcodeKind::RmQrCode),
            ),
            (Decoder::Aztec, has(BarcodeKind::Aztec)),
            (Decoder::DataMatrix, has(BarcodeKind::DataMatrix)),
            (Decoder::Pdf417, has(BarcodeKind::Pdf417)),
            (Decoder::OldQr, qr),
            (Decoder::MaxiCode, has(BarcodeKind::MaxiCode)),
        ];
        Wanted {
            linear: formats(true).collect(),
            matrix: matrix
                .into_iter()
                .filter_map(|(decoder, wanted)| wanted.then_some(decoder))
                .collect(),
            formats: formats(true).chain(formats(false)).collect(),
        }
    }

    /// The decoders worth running on an area with these totals, in order.
    fn plan(&self, totals: &Totals) -> Vec<Decoder> {
        let linear = (!self.linear.is_empty()).then_some(Decoder::Linear);
        let matrix = self.matrix.iter().copied();
        // Linear goes first only where the bars are more than any 2D code
        // has: the rows of a PDF417 can read as a short linear code.
        if totals.mostly_bars() {
            let matrix = matrix.filter(|_| linear.is_none() || !totals.only_bars());
            linear.into_iter().chain(matrix).collect()
        } else {
            matrix
                .chain(linear.filter(|_| totals.some_bars()))
                .collect()
        }
    }

    /// The first barcode the decoders find in `image`; a linear one only if
    /// a second scan line bears it out. With `linear_only`, no 2D decoder
    /// runs.
    fn decode(
        &self,
        crop: &Crop<'_>,
        totals: &Totals,
        linear_only: bool,
    ) -> Option<(RXingResult, Decoder)> {
        let image = &crop.gray;
        let mut plan = self.plan(totals);
        plan.retain(|&d| !linear_only || d == Decoder::Linear);
        plan.retain(|&d| !crop.no_data_matrix || d != Decoder::DataMatrix);
        if plan.is_empty() {
            return None;
        }
        let mut bitmap = bitmap(image.pixels.to_vec(), image.width, image.height)?;
        let hints = hints(self.formats.clone());
        for decoder in plan {
            let result = match decoder {
                Decoder::Linear => self.decode_linear(crop, &mut bitmap, totals.lines()),
                _ => guard(|| {
                    let b = &mut bitmap;
                    if !may_hold(decoder, b) {
                        return None;
                    }
                    match decoder {
                        Decoder::Qr => QrReader.decode_with_hints(b, &hints),
                        Decoder::OldQr => QRCodeReader.decode_with_hints(b, &hints),
                        Decoder::DataMatrix => DataMatrixReader.decode_with_hints(b, &hints),
                        Decoder::Pdf417 => PDF417Reader.decode_with_hints(b, &hints),
                        Decoder::Aztec => AztecReader.decode_with_hints(b, &hints),
                        _ => MaxiCodeReader::default().decode_with_hints(b, &hints),
                    }
                    .ok()
                })
                .flatten(),
            };
            if let Some(result) = result {
                return Some((result, decoder));
            }
        }
        None
    }

    /// A linear code in `image`. What a second line doesn't bear out is
    /// painted over, so that it doesn't hide a code further on.
    fn decode_linear(
        &self,
        crop: &Crop<'_>,
        bitmap: &mut Bitmap,
        lines: Lines,
    ) -> Option<RXingResult> {
        let image = &crop.gray;
        let hints = hints(self.linear.clone());
        let mut could = Could {
            matrix: bitmap.get_black_matrix().clone(),
            cut: crop.cut.then_some(crop.margin),
            rows: None,
            columns: None,
        };
        let mut result = read_linear(bitmap, &hints, lines, &mut could)?;
        let mut painted = Vec::new();
        for _ in 0..MAX_REJECTED {
            if crop.confirms(&result) {
                return Some(result);
            }
            let (first, last) = (result.getPoints().first()?, result.getPoints().last()?);
            let upright = is_upright((first.x, first.y), (last.x, last.y));
            let line = if upright {
                (first.x + last.x) / 2.0
            } else {
                (first.y + last.y) / 2.0
            }
            .max(0.0) as usize;
            let (from, to) = (line.saturating_sub(5), line.saturating_add(6));
            if painted.is_empty() {
                painted = image.pixels.to_vec();
            }
            let strip = if upright {
                Area {
                    x0: from,
                    y0: 0,
                    x1: to,
                    y1: image.height,
                }
            } else {
                Area {
                    x0: 0,
                    y0: from,
                    x1: image.width,
                    y1: to,
                }
            };
            blank(&mut painted, image.width, strip);
            let mut over = self::bitmap(painted.clone(), image.width, image.height)?;
            result = read_linear(&mut over, &hints, lines, &mut could)?;
        }
        crop.confirms(&result).then_some(result)
    }
}

/// The rows and columns of an area that could hold a linear code, found
/// when first needed, in the area as it was before any painting over.
struct Could {
    matrix: BitMatrix,
    /// As [`rule_out::linear_rows`].
    cut: Option<usize>,
    rows: Option<Vec<usize>>,
    /// Rows of the area turned a quarter.
    columns: Option<Vec<usize>>,
}

/// The first linear barcode on the lines of `bitmap` that `could` hold one.
fn read_linear(
    bitmap: &mut Bitmap,
    hints: &DecodeHints,
    lines: Lines,
    could: &mut Could,
) -> Option<RXingResult> {
    guard(|| {
        let mut reader = MultiFormatOneDReader::new(hints);
        let cut = could.cut;
        let matrix = &could.matrix;
        if lines != Lines::Columns {
            let rows = could
                .rows
                .get_or_insert_with(|| rows_to_read(matrix, false, cut));
            let result = read_rows(&mut reader, bitmap, hints, rows);
            if result.is_some() || lines == Lines::Rows {
                return result;
            }
        }
        let columns = could
            .columns
            .get_or_insert_with(|| rows_to_read(matrix, true, cut));
        if columns.is_empty() {
            return None;
        }
        let mut turned = bitmap.rotate_counter_clockwise();
        let mut result = read_rows(&mut reader, &mut turned, hints, columns)?;
        // Back to where the points are before the turn.
        let width = turned.get_height() as f32;
        for point in result.getPointsMut() {
            std::mem::swap(&mut point.x, &mut point.y);
            point.x = width - point.x - 1.0;
        }
        Some(result)
    })?
}

/// The rows of `matrix`, `turned` a quarter or not, that could hold a linear
/// code, in the order `rxing`'s `OneDReader::_do_decode` reads rows: from
/// the middle out.
fn rows_to_read(matrix: &BitMatrix, turned: bool, cut: Option<usize>) -> Vec<usize> {
    let (width, height) = (matrix.width() as usize, matrix.height() as usize);
    let columns = turned.then(|| rule_out::columns_of(matrix));
    // Turned counterclockwise, the last column is the top row.
    let (length, height) = if turned {
        (height, width)
    } else {
        (width, height)
    };
    let step = (height >> 8).max(1);
    let middle = height / 2;
    let order = (0..height).map_while(|x| {
        let by = step.saturating_mul(x.div_ceil(2));
        if x % 2 == 0 {
            Some(middle.saturating_add(by)).filter(|&y| y < height)
        } else {
            middle.checked_sub(by)
        }
    });
    rule_out::linear_rows(order, height, step, cut, |y, out| match &columns {
        Some((bits, tall)) => {
            let column = bits.chunks_exact(*tall).rev().nth(y).unwrap_or_default();
            rule_out::runs(column, length, out);
        }
        None => {
            let row = u32::try_from(y).map(|y| matrix.getRow(y));
            let words = row.as_ref().map_or(&[][..], |r| r.getBitArray());
            rule_out::runs(words, length, out);
        }
    })
}

/// As `rxing` reads them, the `rows` of `bitmap`, each forwards and
/// reversed, for the first linear code.
fn read_rows(
    reader: &mut MultiFormatOneDReader,
    bitmap: &mut Bitmap,
    hints: &DecodeHints,
    rows: &[usize],
) -> Option<RXingResult> {
    let width = bitmap.get_width();
    for &y in rows {
        let Ok(mut row) = bitmap.get_black_row(y) else {
            continue;
        };
        let number = u32::try_from(y).unwrap_or(u32::MAX);
        if let Ok(result) = reader.decode_row(number, &row, hints) {
            return Some(result);
        }
        row.to_mut().reverse();
        if let Ok(mut result) = reader.decode_row(number, &row, hints) {
            // The two ends of the line, as they are in the image.
            if let Some(ends) = result.getPointsMut().get_mut(..2) {
                for end in ends {
                    end.x = width as f32 - end.x - 1.0;
                }
            }
            return Some(result);
        }
    }
    None
}

/// Whether the area of `bitmap` could hold what `decoder` reads.
fn may_hold(decoder: Decoder, bitmap: &Bitmap) -> bool {
    let matrix = || bitmap.get_black_matrix();
    match decoder {
        Decoder::Pdf417 => rule_out::may_hold_pdf417(matrix()),
        Decoder::MaxiCode => rule_out::may_hold_maxicode(matrix()),
        _ => true,
    }
}

type Bitmap = BinaryBitmap<HybridBinarizer<Luma8LuminanceSource>>;

fn bitmap(pixels: Vec<u8>, width: usize, height: usize) -> Option<Bitmap> {
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    guard(|| {
        let source = Luma8LuminanceSource::new(pixels, width, height).ok()?;
        Some(BinaryBitmap::new(HybridBinarizer::new(source)))
    })?
}

/// The bars a linear code was read on, followed line by line to either side
/// for as long as the next line looks like the one before (70 % of its
/// pixels), so that they are found when turned or noisy too.
fn bars_extent(image: &Gray<'_>, points: &[(f32, f32)]) -> Option<Rect> {
    let (&first, &last) = (points.first()?, points.last()?);
    let upright = is_upright(first, last);
    let split = |p: (f32, f32)| if upright { (p.1, p.0) } else { (p.0, p.1) };
    let ((a0, c0), (a1, c1)) = (split(first), split(last));
    let (length, limit) = if upright {
        (image.height, image.width)
    } else {
        (image.width, image.height)
    };
    let index = |v: f32, len: usize| (v.max(0.0) as usize).min(len.saturating_sub(1));
    let (from, to) = (index(a0.min(a1), length), index(a0.max(a1), length));
    let line = solid_line(
        image,
        upright,
        index((c0 + c1) / 2.0, limit),
        limit,
        from..to,
    );
    let at = index((a0 + a1) / 2.0, length);
    let run = bar_run(image, upright, line, length, at)?;
    let (mut low, mut high) = (line, line);
    let (mut from, mut to) = run;
    for down in [false, true] {
        let (mut across, mut run) = (line, run);
        loop {
            let next = if down {
                across.saturating_add(1)
            } else {
                across.wrapping_sub(1)
            };
            if next >= limit {
                break;
            }
            let span = run.1.saturating_sub(run.0).saturating_add(1);
            let same = (run.0..=run.1)
                .filter(|&a| image.dark(upright, a, next) == image.dark(upright, a, across))
                .count();
            if same.saturating_mul(10) < span.saturating_mul(7) {
                break;
            }
            let middle = run.0.saturating_add(span / 2);
            let Some(there) = bar_run(image, upright, next, length, middle) else {
                break;
            };
            (across, run) = (next, there);
            (low, high) = (low.min(across), high.max(across));
            (from, to) = (from.min(run.0), to.max(run.1));
        }
    }
    let (a0, a1) = (from as f64, to.saturating_add(1) as f64);
    let (c0, c1) = (low as f64, high.saturating_add(1) as f64);
    let rect = if upright {
        Rect::new(c0, a0, c1, a1)
    } else {
        Rect::new(a0, c0, a1, c1)
    };
    Some(Rect::new(
        rect.x0 - 2.0,
        rect.y0 - 2.0,
        rect.x1 + 2.0,
        rect.y1 + 2.0,
    ))
}

/// The points of a PDF417 may be those of its start or stop pattern
/// alone. Its rows are followed both ways from them, over gaps a fifth of
/// its height or less (its widest space is 6 modules, and it is rarely
/// under 30 high).
fn whole_pdf417(image: &Gray<'_>, rect: Rect) -> Rect {
    // Upright or turned: its rows run across the longer changes.
    let (x0, x1) = (rect.x0.max(0.0) as usize, rect.x1.ceil() as usize);
    let (y0, y1) = (rect.y0.max(0.0) as usize, rect.y1.ceil() as usize);
    let changes = |upright: bool| {
        let (along, across) = if upright {
            (y0..y1, x0..x1)
        } else {
            (x0..x1, y0..y1)
        };
        across
            .step_by(4)
            .map(|line| {
                along
                    .clone()
                    .zip(along.clone().skip(1))
                    .filter(|&(a, b)| image.dark(upright, a, line) != image.dark(upright, b, line))
                    .count()
            })
            .sum::<usize>()
    };
    let upright = changes(true) > changes(false);
    let (mut from, mut to, band, length) = if upright {
        (y0, y1, x0..x1, image.height)
    } else {
        (x0, x1, y0..y1, image.width)
    };
    let gap = (band.len() / 5).clamp(8, 64);
    let dark = |a: usize| band.clone().any(|line| image.dark(upright, a, line));
    while let Some(next) = (from.saturating_sub(gap)..from).find(|&a| dark(a)) {
        from = next;
    }
    while let Some(next) = (to.saturating_add(1)..to.saturating_add(gap).min(length))
        .rev()
        .find(|&a| dark(a))
    {
        to = next;
    }
    // There is no gap between rows.
    let (mut low, mut high) = (band.start, band.end);
    let limit = if upright { image.width } else { image.height };
    let dark = |line: usize| (from..=to).any(|a| image.dark(upright, a, line));
    while low > 0 && dark(low.saturating_sub(1)) {
        low = low.saturating_sub(1);
    }
    while high < limit && dark(high) {
        high = high.saturating_add(1);
    }
    let (from, to) = (from as f64, to.saturating_add(1) as f64);
    let (low, high) = (low as f64, high as f64);
    if upright {
        Rect::new(low, from, high, to)
    } else {
        Rect::new(from, low, to, high)
    }
}

/// `line`, or a line near it if `line` shows under half the bars that one
/// does: a code can be read from the faint row at its edge, where [`DARK`]
/// sees little of it.
fn solid_line(
    image: &Gray<'_>,
    upright: bool,
    line: usize,
    limit: usize,
    along: std::ops::Range<usize>,
) -> usize {
    let changes = |across: usize| {
        along
            .clone()
            .filter(|&a| {
                image.dark(upright, a, across) != image.dark(upright, a.saturating_add(1), across)
            })
            .count()
    };
    let near = line.saturating_sub(3)..line.saturating_add(4).min(limit);
    let best = near.map(|l| (changes(l), l)).max();
    match best {
        Some((most, other)) if changes(line).saturating_mul(2) < most => other,
        _ => line,
    }
}

/// The pixels of `image` the code whose points these are covers, to paint
/// out.
fn extent(
    image: &Gray<'_>,
    format: BarcodeFormat,
    decoder: Decoder,
    points: &[(f32, f32)],
) -> Option<Area> {
    let kind = BarcodeKind::from_format(format)?;
    let rect = if kind.is_linear() {
        bars_extent(image, points)?
    } else {
        let mut rect = points_rect(image, points)?;
        if decoder == Decoder::Pdf417 {
            rect = whole_pdf417(image, rect);
        }
        let side = (rect.x1 - rect.x0).max(rect.y1 - rect.y0);
        // The older QR detector gives the middles of the finder patterns,
        // up to a quarter of the symbol in from its edges.
        let around = 4.0 + side * if decoder == Decoder::OldQr { 0.3 } else { 0.06 };
        Rect::new(
            rect.x0 - around,
            rect.y0 - around,
            rect.x1 + around,
            rect.y1 + around,
        )
    };
    let clamp = |v: f64, len: usize| (v.max(0.0) as usize).min(len);
    Some(Area {
        x0: clamp(rect.x0.floor(), image.width),
        y0: clamp(rect.y0.floor(), image.height),
        x1: clamp(rect.x1.ceil(), image.width),
        y1: clamp(rect.y1.ceil(), image.height),
    })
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

    /// `area` with `by` more pixels on each side, within the image.
    fn grown(&self, area: Area, by: usize) -> Area {
        Area {
            x0: area.x0.saturating_sub(by),
            y0: area.y0.saturating_sub(by),
            x1: area.x1.saturating_add(by).min(self.width),
            y1: area.y1.saturating_add(by).min(self.height),
        }
    }

    /// The pixels of `area` inside a white margin, and their dimensions.
    fn crop(&self, area: Area, margin: usize) -> (Vec<u8>, usize, usize) {
        let w = area.x1.saturating_sub(area.x0);
        let h = area.y1.saturating_sub(area.y0);
        let margins = margin.saturating_mul(2);
        let (width, height) = (w.saturating_add(margins), h.saturating_add(margins));
        let mut out = vec![u8::MAX; width.saturating_mul(height)];
        let rows = self.pixels.chunks_exact(self.width.max(1)).skip(area.y0);
        let into = out.chunks_exact_mut(width).skip(margin);
        for (from, to) in rows.take(h).zip(into) {
            if let (Some(from), Some(to)) = (
                from.get(area.x0..area.x1),
                to.get_mut(margin..margin.saturating_add(w)),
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

fn hints(formats: HashSet<BarcodeFormat>) -> DecodeHints {
    DecodeHints {
        TryHarder: Some(true),
        AlsoInverted: Some(false),
        ReturnCodabarStartEnd: Some(true),
        PossibleFormats: Some(formats),
        ..DecodeHints::default()
    }
}

/// Whether the two ends of a linear result's scan line run down the image
/// rather than across it.
fn is_upright(from: (f32, f32), to: (f32, f32)) -> bool {
    (from.0 - to.0).abs() < (from.1 - to.1).abs()
}

/// Text and bars of other things can decode as a short linear code on one
/// scan line. A real code reads the same a few pixels further on, so ask
/// that of a strip above or below. 2D codes have their own checks.
fn confirmed(
    image: &Gray<'_>,
    format: BarcodeFormat,
    text: &str,
    [first, last]: [(f32, f32); 2],
) -> bool {
    if BarcodeKind::from_format(format).is_none_or(|k| !k.is_linear()) {
        return true;
    }
    let upright = is_upright(first, last);
    let (length, limit) = if upright {
        (image.height, image.width)
    } else {
        (image.width, image.height)
    };
    let line = if upright {
        (first.0 + last.0) / 2.0
    } else {
        (first.1 + last.1) / 2.0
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
        decode_one(strip, length, height, format).as_deref() == Some(text)
    })
}

/// The text of a linear barcode of `format` in the image, if there is one.
fn decode_one(
    pixels: Vec<u8>,
    width: usize,
    height: usize,
    format: BarcodeFormat,
) -> Option<String> {
    let mut image = bitmap(pixels, width, height)?;
    let hints = hints(HashSet::from([format]));
    // A strip of a few lines: nothing is ruled out of it.
    let result = guard(|| {
        let mut reader = MultiFormatOneDReader::new(&hints);
        reader._do_decode(&mut image, &hints).ok()
    })??;
    Some(result.getText().to_owned())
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
    let ends = index(a0.min(a1), length)..index(a0.max(a1), length);
    let line = solid_line(page, upright, index((c0 + c1) / 2.0, limit), limit, ends);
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
