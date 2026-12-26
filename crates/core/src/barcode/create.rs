//! Making barcodes and drawing them.

use rxing::aztec::AztecWriter;
use rxing::common::BitMatrix;
use rxing::oned::{
    CodaBarWriter, Code39Writer, Code93Writer, Code128Writer, EAN8Writer, EAN13Writer, ITFWriter,
    UPCAWriter, UPCEWriter,
};
use rxing::pdf417::PDF417Writer;
use rxing::qrcode::QRCodeWriter;
use rxing::{EncodeHints, Writer};

use super::{BarcodeKind, datamatrix, guard};
use crate::content::Rect;
use crate::draw::{Color, Drawing, FillRule};
use crate::error::{Error, ErrorKind, Result};

/// Longest text of any kind, in characters: about what the largest QR
/// code holds as digits and letters, and little enough to encode quickly.
const MAX_TEXT_CHARS: usize = 4_300;
/// Widest quiet zone, in modules.
const MAX_QUIET_ZONE: u32 = 100;
/// The characters Code 39 has without its two-character extension.
const CODE39_CHARS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-. $/+%";

/// How much of a 2D barcode can be lost and still be read. More error
/// correction makes a larger symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarcodeCorrection {
    /// QR L (7 %), PDF417 level 2, Aztec 10 %.
    Low,
    /// QR M (15 %), PDF417 level 3, Aztec 23 %.
    Medium,
    /// QR Q (25 %), PDF417 level 4, Aztec 36 %.
    Quartile,
    /// QR H (30 %), PDF417 level 5, Aztec 50 %.
    High,
}

/// Options for [`Barcode::new`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BarcodeOptions {
    /// Error correction, for QR, Aztec and PDF417 only; `None` is
    /// [`BarcodeCorrection::Medium`].
    pub correction: Option<BarcodeCorrection>,
    /// Blank margin in modules, at most 100; for linear kinds, left and
    /// right only. `None` is what the symbology recommends.
    pub quiet_zone: Option<u32>,
}

/// A grid of modules, row by row, 1 for dark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Matrix {
    width: u32,
    height: u32,
    cells: Vec<u8>,
}

impl Matrix {
    /// A `width` × `height` grid where `dark` says so.
    pub(super) fn from_fn(
        width: u32,
        height: u32,
        dark: impl Fn(u32, u32) -> Option<bool>,
    ) -> Matrix {
        let cells = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| u8::from(dark(x, y) == Some(true)))
            .collect();
        Matrix {
            width,
            height,
            cells,
        }
    }

    fn row(&self, y: u32) -> &[u8] {
        let width = self.width as usize;
        let start = width.saturating_mul(y as usize);
        self.cells
            .get(start..start.saturating_add(width))
            .unwrap_or_default()
    }

    fn get(&self, x: u32, y: u32) -> bool {
        x < self.width && self.row(y).get(x as usize) == Some(&1)
    }
}

/// A barcode, as modules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Barcode {
    kind: BarcodeKind,
    text: String,
    matrix: Matrix,
}

fn bad(message: impl Into<Box<str>>) -> Error {
    Error::new(ErrorKind::InvalidArgument, message)
}

impl Barcode {
    /// A barcode of `kind` holding `text`.
    ///
    /// The text each kind takes:
    /// - QR, Aztec, PDF417: any Unicode.
    /// - Data Matrix: Latin-1.
    /// - Code 128, Code 93: ASCII.
    /// - Code 39: digits, upper-case letters and `-. $/+%`.
    /// - Codabar: digits and `-$:/.+`, optionally between start and stop
    ///   letters (A–D, or T, N, *, E); `A` is used if there are none.
    /// - ITF: an even number of digits.
    /// - EAN-13, EAN-8, UPC-A, UPC-E: the digits, with or without the
    ///   check digit, which must be right if given.
    ///
    /// Text a symbol of the kind can't hold is an
    /// [`ErrorKind::InvalidArgument`] error; a kind that can't be made is
    /// [`ErrorKind::Unsupported`].
    pub fn new(kind: BarcodeKind, text: &str, opts: &BarcodeOptions) -> Result<Barcode> {
        if !kind.can_create() {
            return Err(Error::new(
                ErrorKind::Unsupported,
                format!("{} barcodes can be read but not made", kind.as_str()),
            ));
        }
        if text.is_empty() {
            return Err(bad("barcode text must not be empty"));
        }
        if text.chars().count() > MAX_TEXT_CHARS {
            return Err(bad("barcode text is too long (at most 4300 characters)"));
        }
        let corrects = matches!(
            kind,
            BarcodeKind::QrCode | BarcodeKind::Aztec | BarcodeKind::Pdf417
        );
        if opts.correction.is_some() && !corrects {
            return Err(bad(
                "error correction applies to qrcode, aztec and pdf417 only",
            ));
        }
        let quiet = opts.quiet_zone.unwrap_or(match kind {
            BarcodeKind::QrCode => 4,
            BarcodeKind::Aztec => 0,
            BarcodeKind::DataMatrix => 1,
            BarcodeKind::Pdf417 => 2,
            BarcodeKind::Ean13 | BarcodeKind::UpcA => 11,
            BarcodeKind::UpcE => 9,
            BarcodeKind::Ean8 => 7,
            _ => 10,
        });
        if quiet > MAX_QUIET_ZONE {
            return Err(bad("quiet zone must be at most 100 modules"));
        }
        let text = checked_text(kind, text)?;
        let correction = opts.correction.unwrap_or(BarcodeCorrection::Medium);
        let bare = guard(|| symbol(kind, &text, correction)).ok_or_else(|| {
            Error::new(
                ErrorKind::Internal,
                "the barcode encoder failed on this text",
            )
        })??;

        let (side, ends) = (quiet, quiet.saturating_mul(2));
        let width = bare.width.saturating_add(ends);
        // Bars have no margin above or below: they are as tall as drawn.
        let (top, height) = if kind.is_linear() {
            (0, bare.height)
        } else {
            (side, bare.height.saturating_add(ends))
        };
        let matrix = Matrix::from_fn(width, height, |x, y| {
            Some(bare.get(x.checked_sub(side)?, y.checked_sub(top)?))
        });
        Ok(Barcode { kind, text, matrix })
    }

    pub fn kind(&self) -> BarcodeKind {
        self.kind
    }

    /// The text as encoded: with the check digit for EAN and UPC, and the
    /// start and stop letters for Codabar.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Width in modules, quiet zone included.
    pub fn width(&self) -> u32 {
        self.matrix.width
    }

    /// Height in modules, quiet zone included; 1 for linear kinds.
    pub fn height(&self) -> u32 {
        self.matrix.height
    }

    /// Whether the module at (`x`, `y`) is dark; `false` outside.
    pub fn is_dark(&self, x: u32, y: u32) -> bool {
        self.matrix.get(x, y)
    }

    /// The modules row by row, 1 for dark and 0 for light.
    pub fn modules(&self) -> Vec<u8> {
        self.matrix.cells.clone()
    }

    /// Add the barcode to `drawing`, in black, in `rect` (`x0 y0 x1 y1`).
    /// 2D kinds keep square modules and are centred in it; linear kinds
    /// fill it. No background is painted, so `rect` should be on a light
    /// part of the page.
    pub fn draw(&self, drawing: &mut Drawing, rect: Rect) -> Result<()> {
        let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return Err(bad("barcode rect must have a positive width and height"));
        }
        let mut mx = w / f64::from(self.width().max(1));
        let mut my = h / f64::from(self.height().max(1));
        let (mut left, mut top) = (rect.x0, rect.y0);
        if !self.kind.is_linear() {
            let module = mx.min(my);
            left += (w - module * f64::from(self.width())) / 2.0;
            top += (h - module * f64::from(self.height())) / 2.0;
            (mx, my) = (module, module);
        }
        drawing.save().fill_color(Color::Gray(0.0));
        let mut any = false;
        for [x0, y0, x1, y1] in self.blocks() {
            let (x, y) = (left + mx * f64::from(x0), top + my * f64::from(y0));
            let w = left + mx * f64::from(x1) - x;
            let h = top + my * f64::from(y1) - y;
            drawing.rect(x, y, w, h);
            any = true;
        }
        if any {
            drawing.fill(FillRule::NonZero);
        }
        drawing.restore();
        Ok(())
    }

    /// The dark modules as rectangles `[x0, y0, x1, y1]` (ends excluded):
    /// each row's runs, with equal runs on consecutive rows joined.
    pub fn blocks(&self) -> Vec<[u32; 4]> {
        let mut done = Vec::new();
        // Blocks that reach the row above, in order of `x0`.
        let mut open: Vec<[u32; 4]> = Vec::new();
        for y in 0..self.height() {
            let mut runs: Vec<[u32; 4]> = Vec::new();
            for (x, &cell) in (0u32..).zip(self.matrix.row(y)) {
                if cell == 0 {
                    continue;
                }
                let end = x.saturating_add(1);
                match runs.last_mut() {
                    Some(run) if run[2] == x => run[2] = end,
                    _ => runs.push([x, y, end, y.saturating_add(1)]),
                }
            }
            for run in &mut runs {
                if let Ok(i) = open.binary_search_by_key(&run[0], |b| b[0])
                    && let Some(above) = open.get(i)
                    && above[2] == run[2]
                {
                    run[1] = above[1];
                }
            }
            for block in open {
                let goes_on = runs
                    .binary_search_by_key(&block[0], |r| r[0])
                    .ok()
                    .and_then(|i| runs.get(i))
                    .is_some_and(|r| r[2] == block[2]);
                if !goes_on {
                    done.push(block);
                }
            }
            open = runs;
        }
        done.extend(open);
        done
    }
}

/// `text` as it will be encoded, or why `kind` can't take it. This also
/// keeps out everything known to make the writers panic.
fn checked_text(kind: BarcodeKind, text: &str) -> Result<String> {
    let require = |ok: bool, what: &str| {
        if ok {
            Ok(())
        } else {
            Err(bad(format!("{} takes {what}", kind.as_str())))
        }
    };
    match kind {
        BarcodeKind::Code39 => require(
            text.chars().all(|c| CODE39_CHARS.contains(c)),
            "digits, upper-case letters (not lower-case) and -. $/+% only",
        )?,
        BarcodeKind::Code93 | BarcodeKind::Code128 => {
            require(text.is_ascii(), "ASCII characters only")?;
        }
        BarcodeKind::DataMatrix => require(
            text.chars().all(|c| u32::from(c) <= 0xFF),
            "Latin-1 characters only",
        )?,
        BarcodeKind::Itf => require(
            text.len().is_multiple_of(2) && text.bytes().all(|b| b.is_ascii_digit()),
            "an even number of digits",
        )?,
        BarcodeKind::Codabar => return codabar_text(text),
        BarcodeKind::Ean13 => return gtin_text(kind, text, 13),
        BarcodeKind::UpcA => return gtin_text(kind, text, 12),
        BarcodeKind::Ean8 => return gtin_text(kind, text, 8),
        BarcodeKind::UpcE => return upce_text(text),
        _ => {}
    }
    Ok(text.to_owned())
}

/// Codabar text with its start and stop letters, as A–D.
fn codabar_text(text: &str) -> Result<String> {
    let guard_letter = |c: char| match c.to_ascii_uppercase() {
        c @ 'A'..='D' => Some((c, false)),
        'T' => Some(('A', true)),
        'N' => Some(('B', true)),
        '*' => Some(('C', true)),
        'E' => Some(('D', true)),
        _ => None,
    };
    let mut body = text.chars();
    let first = body.next().and_then(guard_letter);
    let last = body.next_back().and_then(guard_letter);
    let (start, body, stop) = match (first, last) {
        (Some((start, a)), Some((stop, b))) if a == b => (start, body.as_str(), stop),
        _ => ('A', text, 'A'),
    };
    if body.is_empty()
        || !body
            .chars()
            .all(|c| c.is_ascii_digit() || "-$:/.+".contains(c))
    {
        return Err(bad(
            "codabar takes digits and -$:/.+, optionally between a matching pair of start and stop letters",
        ));
    }
    Ok(format!("{start}{body}{stop}"))
}

/// The GS1 check digit for `digits`: weights 3 and 1 from the right.
fn check_digit(digits: &[u8]) -> u8 {
    let sum: u32 = digits
        .iter()
        .rev()
        .zip([3u32, 1].into_iter().cycle())
        .map(|(d, weight)| u32::from(d.saturating_sub(b'0')).saturating_mul(weight))
        .fold(0, u32::saturating_add);
    let digit = 10u32.saturating_sub(sum % 10) % 10;
    b'0'.saturating_add(u8::try_from(digit).unwrap_or(0))
}

/// `text` (`length` digits with the check digit, or one less without) with
/// its check digit, which `expanded` digits are summed for.
fn with_check(kind: BarcodeKind, text: &str, length: usize, expanded: &[u8]) -> Result<String> {
    let check = char::from(check_digit(expanded));
    if text.len() < length {
        Ok(format!("{text}{check}"))
    } else if text.ends_with(check) {
        Ok(text.to_owned())
    } else {
        Err(bad(format!(
            "wrong {} check digit: it should be {check}",
            kind.as_str()
        )))
    }
}

fn digits_of_length(kind: BarcodeKind, text: &str, length: usize) -> Result<()> {
    let short = length.saturating_sub(1);
    if (text.len() == short || text.len() == length) && text.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(bad(format!(
            "{} takes {short} digits, or {length} with the check digit",
            kind.as_str()
        )))
    }
}

fn gtin_text(kind: BarcodeKind, text: &str, length: usize) -> Result<String> {
    digits_of_length(kind, text, length)?;
    let data = text.as_bytes().get(..length.saturating_sub(1));
    with_check(kind, text, length, data.unwrap_or_default())
}

/// UPC-E's check digit is that of the UPC-A number it abbreviates.
fn upce_text(text: &str) -> Result<String> {
    let kind = BarcodeKind::UpcE;
    digits_of_length(kind, text, 8)?;
    let Some(&[system @ (b'0' | b'1'), a, b, c, d, e, f]) = text.as_bytes().get(..7) else {
        return Err(bad("upce numbers start with 0 or 1"));
    };
    let zero = b'0';
    let upca = match f {
        b'0'..=b'2' => [system, a, b, f, zero, zero, zero, zero, c, d, e],
        b'3' => [system, a, b, c, zero, zero, zero, zero, zero, d, e],
        b'4' => [system, a, b, c, d, zero, zero, zero, zero, zero, e],
        _ => [system, a, b, c, d, e, zero, zero, zero, zero, f],
    };
    with_check(kind, text, 8, &upca)
}

/// The modules of `text`, without a quiet zone.
fn symbol(kind: BarcodeKind, text: &str, correction: BarcodeCorrection) -> Result<Matrix> {
    let too_long = || {
        bad(format!(
            "the text doesn't fit in a {} barcode",
            kind.as_str()
        ))
    };
    if kind == BarcodeKind::DataMatrix {
        return datamatrix::encode(text).ok_or_else(too_long);
    }
    let level = |low, medium, quartile, high| match correction {
        BarcodeCorrection::Low => low,
        BarcodeCorrection::Medium => medium,
        BarcodeCorrection::Quartile => quartile,
        BarcodeCorrection::High => high,
    };
    let ec = match kind {
        BarcodeKind::QrCode => Some(level("L", "M", "Q", "H")),
        BarcodeKind::Pdf417 => Some(level("2", "3", "4", "5")),
        BarcodeKind::Aztec => Some(level("10", "23", "36", "50")),
        _ => None,
    };
    let hints = EncodeHints {
        // No margin, and one pixel a module.
        Margin: Some("0".to_owned()),
        ErrorCorrection: ec.map(str::to_owned),
        CharacterSet: (!text.is_ascii()).then(|| "UTF-8".to_owned()),
        ..EncodeHints::default()
    };
    let writer: Box<dyn Writer> = match kind {
        BarcodeKind::Aztec => Box::new(AztecWriter),
        BarcodeKind::Codabar => Box::new(CodaBarWriter),
        BarcodeKind::Code39 => Box::new(Code39Writer),
        BarcodeKind::Code93 => Box::new(Code93Writer),
        BarcodeKind::Code128 => Box::new(Code128Writer),
        BarcodeKind::Ean8 => Box::new(EAN8Writer),
        BarcodeKind::Ean13 => Box::new(EAN13Writer),
        BarcodeKind::Itf => Box::new(ITFWriter),
        BarcodeKind::Pdf417 => Box::new(PDF417Writer),
        BarcodeKind::QrCode => Box::new(QRCodeWriter),
        BarcodeKind::UpcA => Box::new(UPCAWriter::default()),
        BarcodeKind::UpcE => Box::new(UPCEWriter),
        _ => return Err(Error::new(ErrorKind::Unsupported, "kind can't be made")),
    };
    let bits: BitMatrix = writer
        .encode_with_hints(text, &kind.format(), 0, 0, &hints)
        // Checked text fails only by being more than the symbol holds.
        .map_err(|_| too_long())?;
    Ok(Matrix::from_fn(
        bits.getWidth(),
        bits.getHeight(),
        |x, y| Some(bits.get(x, y)),
    ))
}
