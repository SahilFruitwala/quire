//! Optional parts that may live elsewhere (D68, D112, D273, D303): the image
//! decoders the renderer can call, the shaper for written text and the
//! runner of TrueType instructions. Each is built in behind a Cargo feature,
//! supplied by the caller (the WASM build takes them from the optional codecs
//! package), or left out. Without a decoder, images in that codec aren't
//! drawn; without a shaper, text is written one glyph per character; without
//! the instructions, fonts that need them are drawn as they are stored.

use std::fmt;
use std::sync::Arc;

/// The glyphs of one font as its instructions place them: a glyph ID to a
/// simple `glyf` entry without instructions, empty for no outline, or `None`
/// to draw the outline the font stores (D303).
pub type PlacedGlyphs = dyn Fn(u16) -> Option<Vec<u8>> + Send + Sync;

/// The runner of TrueType instructions: an embedded font file to its glyphs,
/// `None` when the font doesn't need its instructions. The built-in one is
/// `instructions::Placer`, behind the `font-instructions` feature (D303). It
/// is asked about TrueType fonts with a font program (`fpgm`), when rendering
/// loads them, and the answer for each glyph as that glyph is drawn.
pub type FontInstructions = dyn Fn(&[u8]) -> Option<Arc<PlacedGlyphs>> + Send + Sync;

/// A decoded 1-bit image: `height` rows of `width.div_ceil(8)` bytes, most
/// significant bit first, 0 for black (DeviceGray samples, ISO 32000-1
/// §7.4.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bilevel {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// A JBIG2 decoder: the embedded stream's bytes and its `/JBIG2Globals`
/// stream's bytes (empty when there is none) to the page. `None` when the
/// data can't be decoded.
pub type Jbig2Decoder = dyn Fn(&[u8], &[u8]) -> Option<Bilevel> + Send + Sync;

/// A JPEG 2000 image's colour space, from its JP2 header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JpxSpace {
    Gray,
    Rgb,
    Cmyk,
    /// An embedded ICC profile.
    Icc(Vec<u8>),
    /// Not given, or not one of these: by its channel count.
    Unknown,
}

/// A decoded JPEG 2000 image: `width × height` pixels of `channels` colour
/// samples, then an alpha sample if `alpha`, 8 bits each, interleaved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpxImage {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub alpha: bool,
    pub space: JpxSpace,
    pub data: Vec<u8>,
}

/// What a JPEG 2000 decode is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JpxOptions {
    /// Look palette indices up in the image's own palette. Off when the
    /// PDF gives an Indexed colour space, which looks them up instead.
    pub palette: bool,
    /// Decode at about 1/`scale` of full size (1, 2, 4 or 8) where the
    /// data allows, for an image that's drawn reduced anyway (D90, D114).
    /// A decoder may return any size; 1 asks for full size.
    pub scale: usize,
}

impl JpxOptions {
    /// Full size, the image's own palette applied.
    pub const FULL: JpxOptions = JpxOptions {
        palette: true,
        scale: 1,
    };
}

/// A WebP decoder (#143, D145): the file and the most bytes its pixels may
/// take to the image (RGB, with alpha if it has any; the first frame of an
/// animation) as a [`JpxImage`] in `JpxSpace::Rgb`, `None` when it can't be
/// decoded or is too large.
pub type WebpDecoder = dyn Fn(&[u8], u64) -> Option<JpxImage> + Send + Sync;

/// A JPEG 2000 decoder: the data (a JP2 file or a bare codestream) to the
/// image, `None` when it can't be decoded.
pub type JpxDecoder = dyn Fn(&[u8], &JpxOptions) -> Option<JpxImage> + Send + Sync;

impl JpxImage {
    /// As bytes, for a decoder in another WASM module: width and height
    /// (u32 LE), channels, alpha (0/1), space (0 gray, 1 RGB, 2 CMYK, 3
    /// ICC, 4 unknown), the profile's length (u32 LE) and bytes, then the
    /// samples.
    pub fn to_bytes(&self) -> Option<Vec<u8>> {
        let (space, icc): (u8, &[u8]) = match &self.space {
            JpxSpace::Gray => (0, &[]),
            JpxSpace::Rgb => (1, &[]),
            JpxSpace::Cmyk => (2, &[]),
            JpxSpace::Icc(p) => (3, p),
            JpxSpace::Unknown => (4, &[]),
        };
        let mut out =
            Vec::with_capacity(self.data.len().saturating_add(icc.len()).saturating_add(15));
        // The header in one piece: smaller in the codecs module.
        let [w0, w1, w2, w3] = u32::try_from(self.width).ok()?.to_le_bytes();
        let [h0, h1, h2, h3] = u32::try_from(self.height).ok()?.to_le_bytes();
        let [i0, i1, i2, i3] = u32::try_from(icc.len()).ok()?.to_le_bytes();
        let channels = u8::try_from(self.channels).ok()?;
        let alpha = u8::from(self.alpha);
        out.extend([
            w0, w1, w2, w3, h0, h1, h2, h3, channels, alpha, space, i0, i1, i2, i3,
        ]);
        out.extend_from_slice(icc);
        out.extend_from_slice(&self.data);
        Some(out)
    }

    /// [`JpxImage::to_bytes`] read back; `None` unless the samples fill
    /// exactly the size given.
    pub fn from_bytes(b: &[u8]) -> Option<JpxImage> {
        let word = |i: usize| -> Option<usize> {
            let w: [u8; 4] = b.get(i..i.checked_add(4)?)?.try_into().ok()?;
            usize::try_from(u32::from_le_bytes(w)).ok()
        };
        let (width, height) = (word(0)?, word(4)?);
        let channels = usize::from(*b.get(8)?);
        let alpha = *b.get(9)? != 0;
        let icc_len = word(11)?;
        let icc = b.get(15..15usize.checked_add(icc_len)?)?;
        let space = match *b.get(10)? {
            0 => JpxSpace::Gray,
            1 => JpxSpace::Rgb,
            2 => JpxSpace::Cmyk,
            3 => JpxSpace::Icc(icc.to_vec()),
            _ => JpxSpace::Unknown,
        };
        let data = b.get(15usize.checked_add(icc_len)?..)?.to_vec();
        let per = channels.checked_add(usize::from(alpha))?;
        (data.len() == width.checked_mul(height)?.checked_mul(per)?).then_some(JpxImage {
            width,
            height,
            channels,
            alpha,
            space,
            data,
        })
    }
}

/// A text shaper: the font file, the member's index in it, a paragraph of
/// text, the most a line may measure in font units (infinite for one line)
/// and the size in points, to the lines as content-stream text. `None` when
/// it can't shape with the font: the text is then written unshaped. The
/// built-in one is `shaping::shape`, behind the `shaping` feature (D273).
///
/// The shaper writes everything but the glyphs' codes, which the document
/// assigns. A *chunk* is a 32-bit little-endian length and that many bytes.
/// The answer is one chunk per line, each holding:
///
/// - the line's width in 1/1000 em (`f64`, little-endian);
/// - how many of its glyphs the font doesn't have (`u32`, little-endian);
/// - unless the line has no glyphs, for each glyph from left to right two
///   chunks: the content before the glyph's code, and the glyph's ID (`u16`,
///   little-endian) followed by the text it stands for in UTF-8 (the same
///   glyph and text share a code); then a chunk of content after the last
///   code and an empty chunk.
///
/// The content is balanced text operators for between `BT` and `ET`, the
/// text position at the line's start, without a final newline. Each code is
/// written after its content as four hexadecimal digits, so a glyph is
/// inside a hex string there. Widths in the document are the font's `hmtx`
/// advances in 1/1000 em, rounded.
pub type Shaper = dyn Fn(&[u8], u32, &str, f64, f64) -> Option<Vec<u8>> + Send + Sync;

/// Decode a WebP file with `codecs`' WebP decoder: for the codecs module,
/// which hands the image to another WASM module (D145).
pub fn decode_webp(codecs: &Codecs, data: &[u8], max: u64) -> Option<JpxImage> {
    codecs.webp(data, max)
}

/// The optional parts that may live elsewhere: the image decoders a render
/// (JBIG2, JPEG 2000) or an open (WebP, through
/// [`OpenOptions::codecs`](crate::OpenOptions)) may use, and the shaper for
/// written text. The default is every one built into this crate: JBIG2 with
/// the `jbig2` feature, JPEG 2000 with `jpx`, WebP with `webp` and the
/// shaper with `shaping` (all on by default). Cheap to clone.
#[derive(Clone)]
pub struct Codecs {
    jbig2: Option<Arc<Jbig2Decoder>>,
    jpx: Option<Arc<JpxDecoder>>,
    webp: Option<Arc<WebpDecoder>>,
    shaper: Option<Arc<Shaper>>,
    font_instructions: Option<Arc<FontInstructions>>,
}

impl Codecs {
    /// Nothing optional: such images aren't drawn, text isn't shaped and no
    /// TrueType instructions run.
    pub const fn none() -> Codecs {
        Codecs {
            jbig2: None,
            jpx: None,
            webp: None,
            shaper: None,
            font_instructions: None,
        }
    }

    /// The decoders, shaper and instructions built into this crate (see [`Codecs`]).
    pub fn builtin() -> Codecs {
        // One shared instance, so default options compare equal.
        #[cfg(feature = "jbig2")]
        let jbig2: Option<Arc<Jbig2Decoder>> = {
            static JBIG2: std::sync::OnceLock<Arc<Jbig2Decoder>> = std::sync::OnceLock::new();
            Some(Arc::clone(JBIG2.get_or_init(|| {
                Arc::new(|data: &[u8], globals: &[u8]| {
                    crate::jbig2::decode(data, (!globals.is_empty()).then_some(globals))
                })
            })))
        };
        #[cfg(not(feature = "jbig2"))]
        let jbig2 = None;
        #[cfg(feature = "jpx")]
        let jpx: Option<Arc<JpxDecoder>> = {
            static JPX: std::sync::OnceLock<Arc<JpxDecoder>> = std::sync::OnceLock::new();
            Some(Arc::clone(JPX.get_or_init(|| {
                Arc::new(|data: &[u8], opts: &JpxOptions| crate::jpx::decode(data, opts))
            })))
        };
        #[cfg(not(feature = "jpx"))]
        let jpx = None;
        #[cfg(feature = "webp")]
        let webp: Option<Arc<WebpDecoder>> = {
            static WEBP: std::sync::OnceLock<Arc<WebpDecoder>> = std::sync::OnceLock::new();
            Some(Arc::clone(WEBP.get_or_init(|| {
                Arc::new(|data: &[u8], max: u64| crate::formats::webp::decode(data, max))
            })))
        };
        #[cfg(not(feature = "webp"))]
        let webp = None;
        #[cfg(feature = "shaping")]
        let shaper: Option<Arc<Shaper>> = {
            static SHAPER: std::sync::OnceLock<Arc<Shaper>> = std::sync::OnceLock::new();
            Some(Arc::clone(
                SHAPER.get_or_init(|| Arc::new(crate::shaping::shape)),
            ))
        };
        #[cfg(not(feature = "shaping"))]
        let shaper = None;
        #[cfg(feature = "font-instructions")]
        let font_instructions: Option<Arc<FontInstructions>> = {
            static PLACE: std::sync::OnceLock<Arc<FontInstructions>> = std::sync::OnceLock::new();
            Some(Arc::clone(PLACE.get_or_init(|| {
                Arc::new(|font: &[u8]| {
                    let placer = crate::instructions::Placer::new(font)?;
                    Some(Arc::new(move |gid| placer.glyph(gid)) as Arc<PlacedGlyphs>)
                })
            })))
        };
        #[cfg(not(feature = "font-instructions"))]
        let font_instructions = None;
        Codecs {
            jbig2,
            jpx,
            webp,
            shaper,
            font_instructions,
        }
    }

    /// Use `f` to run TrueType instructions, in place of any other.
    pub fn with_font_instructions(
        mut self,
        f: impl Fn(&[u8]) -> Option<Arc<PlacedGlyphs>> + Send + Sync + 'static,
    ) -> Codecs {
        self.font_instructions = Some(Arc::new(f));
        self
    }

    /// Draw every TrueType font from the outlines it stores.
    pub fn without_font_instructions(mut self) -> Codecs {
        self.font_instructions = None;
        self
    }

    /// Whether TrueType instructions can run.
    pub fn has_font_instructions(&self) -> bool {
        self.font_instructions.is_some()
    }

    pub(crate) fn font_instructions(&self, font: &[u8]) -> Option<Arc<PlacedGlyphs>> {
        self.font_instructions.as_ref().and_then(|f| f(font))
    }

    /// Use `f` to shape written text, in place of any other.
    pub fn with_shaper(
        mut self,
        f: impl Fn(&[u8], u32, &str, f64, f64) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Codecs {
        self.shaper = Some(Arc::new(f));
        self
    }

    /// Write text one glyph per character, in logical order.
    pub fn without_shaper(mut self) -> Codecs {
        self.shaper = None;
        self
    }

    /// Whether a shaper is set.
    pub fn has_shaper(&self) -> bool {
        self.shaper.is_some()
    }

    pub(crate) fn shape(
        &self,
        font: &[u8],
        index: u32,
        text: &str,
        max: f64,
        size: f64,
    ) -> Option<Vec<u8>> {
        self.shaper
            .as_ref()
            .and_then(|f| f(font, index, text, max, size))
    }

    /// Use `f` for JBIG2 data, in place of any other.
    pub fn with_jbig2(
        mut self,
        f: impl Fn(&[u8], &[u8]) -> Option<Bilevel> + Send + Sync + 'static,
    ) -> Codecs {
        self.jbig2 = Some(Arc::new(f));
        self
    }

    /// Leave JBIG2 images undrawn.
    pub fn without_jbig2(mut self) -> Codecs {
        self.jbig2 = None;
        self
    }

    /// Use `f` for JPEG 2000 data, in place of any other.
    pub fn with_jpx(
        mut self,
        f: impl Fn(&[u8], &JpxOptions) -> Option<JpxImage> + Send + Sync + 'static,
    ) -> Codecs {
        self.jpx = Some(Arc::new(f));
        self
    }

    /// Leave JPEG 2000 images undrawn.
    pub fn without_jpx(mut self) -> Codecs {
        self.jpx = None;
        self
    }

    /// Use `f` for WebP files, in place of any other.
    pub fn with_webp(
        mut self,
        f: impl Fn(&[u8], u64) -> Option<JpxImage> + Send + Sync + 'static,
    ) -> Codecs {
        self.webp = Some(Arc::new(f));
        self
    }

    /// Refuse WebP files (`unsupported`).
    pub fn without_webp(mut self) -> Codecs {
        self.webp = None;
        self
    }

    /// Whether a WebP decoder is set.
    pub fn has_webp(&self) -> bool {
        self.webp.is_some()
    }

    pub(crate) fn webp(&self, data: &[u8], max: u64) -> Option<JpxImage> {
        self.webp.as_ref().and_then(|f| f(data, max))
    }

    /// Whether a JPEG 2000 decoder is set.
    pub fn has_jpx(&self) -> bool {
        self.jpx.is_some()
    }

    pub(crate) fn jpx(&self, data: &[u8], opts: &JpxOptions) -> Option<JpxImage> {
        self.jpx.as_ref().and_then(|f| f(data, opts))
    }

    /// Whether a JBIG2 decoder is set.
    pub fn has_jbig2(&self) -> bool {
        self.jbig2.is_some()
    }

    pub(crate) fn jbig2(&self, data: &[u8], globals: &[u8]) -> Option<Bilevel> {
        self.jbig2.as_ref().and_then(|f| f(data, globals))
    }
}

impl Default for Codecs {
    fn default() -> Codecs {
        Codecs::builtin()
    }
}

impl fmt::Debug for Codecs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Codecs")
            .field("jbig2", &self.jbig2.is_some())
            .field("jpx", &self.jpx.is_some())
            .field("webp", &self.webp.is_some())
            .field("shaper", &self.shaper.is_some())
            .field("font_instructions", &self.font_instructions.is_some())
            .finish()
    }
}

impl PartialEq for Codecs {
    /// Equal when they use the same decoders, shaper and instructions.
    fn eq(&self, other: &Codecs) -> bool {
        let jbig2 = match (&self.jbig2, &other.jbig2) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let jpx = match (&self.jpx, &other.jpx) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let webp = match (&self.webp, &other.webp) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let shaper = match (&self.shaper, &other.shaper) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let font_instructions = match (&self.font_instructions, &other.font_instructions) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        jbig2 && jpx && webp && shaper && font_instructions
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn jpx_images_round_trip_as_bytes() {
        for (space, channels, alpha) in [
            (JpxSpace::Gray, 1, false),
            (JpxSpace::Rgb, 3, true),
            (JpxSpace::Cmyk, 4, false),
            (JpxSpace::Icc(vec![1, 2, 3]), 3, false),
            (JpxSpace::Unknown, 2, true),
        ] {
            let per = channels + usize::from(alpha);
            let img = JpxImage {
                width: 3,
                height: 2,
                channels,
                alpha,
                space,
                data: (0..6 * per).map(|v| v as u8).collect(),
            };
            let b = img.to_bytes().unwrap();
            assert_eq!(JpxImage::from_bytes(&b), Some(img));
            // Short or long data, or a truncated header, is refused.
            assert_eq!(JpxImage::from_bytes(&b[..b.len() - 1]), None);
            assert_eq!(JpxImage::from_bytes(&[b.as_slice(), &[0]].concat()), None);
            assert_eq!(JpxImage::from_bytes(&b[..10]), None);
        }
    }
}
