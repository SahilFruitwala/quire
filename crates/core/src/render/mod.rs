//! Rendering pages to pixels (D62; umbrella #79).
//!
//! The interpreter ([`interp`], #113) reads a page's content and drives a
//! [`Device`]; [`draw::DrawDevice`] (#114) rasterises into a pixmap. This
//! first stage draws paths: fills, strokes, clipping, device, ICC-based,
//! Lab, Indexed colour, constant alpha, and form XObjects, plus text in
//! embedded fonts and Type 3 fonts (#115), and in fonts that aren't
//! embedded through substitutes the caller registers in a [`FontSet`]
//! (#116, D66), images (#117, D67; CCITT D110, and JBIG2 and JPEG 2000
//! through [`crate::codecs::Codecs`], D112, D113), shadings and patterns (#120, D69), and transparency (#121,
//! D78): groups, soft masks and blend modes, and annotations' appearance
//! streams (#122, D91). Knockout groups and group colour spaces are not
//! drawn yet.
//!
//! The module depends on the rest of the crate only through `Document`,
//! the content parser and object types, so it can move to its own WASM
//! module if the bundle budget calls for it (D62, option 6).

mod blend;
pub(crate) mod colour;
mod draw;
mod encode;
mod fonts;
pub(crate) mod function;
pub(crate) mod icc;
mod image;
mod interp;
mod oc;
mod path;
mod pdfout;
mod raster;
mod shading;
mod stroke;
mod svg;
pub(crate) mod vector;

pub use fonts::{FontSet, FontSlot};
pub use vector::{DEFAULT_RASTER_DPI, VectorOptions};

use std::rc::Rc;
use std::sync::Arc;

use crate::content::Matrix;
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::redact::DisplayFrame;

pub(crate) use blend::Blend;
pub(crate) use colour::DeviceColour;
pub(crate) use draw::Mask;
pub(crate) use image::Raster;
pub(crate) use path::Path;
pub(crate) use raster::FillRule;
pub(crate) use shading::Shading;
pub(crate) use stroke::StrokeStyle;

/// Default for [`RenderOptions::max_bytes`]: 256 MiB.
pub const DEFAULT_MAX_RENDER_BYTES: usize = 256 * 1024 * 1024;
/// Largest output side in pixels.
const MAX_SIDE: f64 = 65_535.0;

/// Output pixel layout, 8 bits per channel, alpha not premultiplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PixelFormat {
    #[default]
    Rgba,
    Rgb,
    Gray,
    GrayAlpha,
}

impl PixelFormat {
    /// Bytes per pixel.
    pub fn channels(self) -> usize {
        match self {
            PixelFormat::Rgba => 4,
            PixelFormat::Rgb => 3,
            PixelFormat::Gray => 1,
            PixelFormat::GrayAlpha => 2,
        }
    }
}

/// Options for [`Document::render_page`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct RenderOptions {
    /// Pixels per point (1 = 72 dpi). Ignored when `dpi`, `width` or
    /// `height` is set.
    pub scale: f64,
    /// Dots per inch; overrides `scale`.
    pub dpi: Option<f64>,
    /// Fit the displayed page into this many pixels wide (and/or `height`
    /// high), keeping its aspect ratio; overrides `scale` and `dpi`.
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: PixelFormat,
    /// Background colour (RGB, 0–1); white by default.
    pub background: [f64; 3],
    /// Start from transparent instead of `background` (formats with alpha).
    pub transparent: bool,
    /// Most bytes the page image and its working buffers may use.
    pub max_bytes: usize,
    /// Substitutes for fonts that aren't embedded (#116). Empty by
    /// default, so such text isn't drawn.
    pub fonts: FontSet,
    /// Draw annotations' appearances (#122, D91); on by default.
    pub annotations: bool,
    /// Optional image decoders (D68, D112): by default those built in
    /// (JBIG2 with the `jbig2` feature). Images in a codec without a
    /// decoder aren't drawn, unless an earlier render of the same document
    /// decoded them: decoded images are kept on the document (D73).
    pub codecs: crate::codecs::Codecs,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            scale: 1.0,
            dpi: None,
            width: None,
            height: None,
            format: PixelFormat::Rgba,
            background: [1.0; 3],
            transparent: false,
            max_bytes: DEFAULT_MAX_RENDER_BYTES,
            fonts: FontSet::default(),
            annotations: true,
            codecs: crate::codecs::Codecs::default(),
        }
    }
}

/// A rendered page.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pixmap {
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: usize,
    pub format: PixelFormat,
    pub data: Vec<u8>,
}

/// How a path is painted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Paint {
    pub colour: DeviceColour,
    /// Constant alpha (`/ca` or `/CA`).
    pub alpha: f64,
}

/// Decoded image XObjects kept on the document between renders, by
/// object and drawn size in pixels (D73), up to [`ImageCache::MAX_BYTES`].
#[derive(Default)]
pub(crate) struct ImageCache {
    map: std::collections::HashMap<(crate::object::ObjId, u64, u64), Arc<image::Raster>>,
    bytes: usize,
}

impl std::fmt::Debug for ImageCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ImageCache({} images, {} bytes)",
            self.map.len(),
            self.bytes
        )
    }
}

impl ImageCache {
    /// Most bytes of decoded images kept per document.
    pub(crate) const MAX_BYTES: usize = 64 * 1024 * 1024;

    fn get(&self, key: &(crate::object::ObjId, u64, u64)) -> Option<Arc<image::Raster>> {
        self.map.get(key).cloned()
    }

    /// Keep `r`, emptying the cache first if it would grow past its limit.
    fn insert(&mut self, key: (crate::object::ObjId, u64, u64), r: &Arc<image::Raster>) {
        if r.bytes() > Self::MAX_BYTES {
            return;
        }
        if self.bytes.saturating_add(r.bytes()) > Self::MAX_BYTES {
            self.map.clear();
            self.bytes = 0;
        }
        self.bytes = self.bytes.saturating_add(r.bytes());
        self.map.insert(key, Arc::clone(r));
    }
}

/// What the interpreter draws onto (D62). Paths are in the content's user
/// space; `ctm` maps them to page default user space.
pub(crate) trait Device {
    fn fill_path(&mut self, path: &Path, rule: FillRule, ctm: &Matrix, paint: &Paint)
    -> Result<()>;
    fn stroke_path(
        &mut self,
        path: &Path,
        style: &StrokeStyle,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()>;
    /// Fill a glyph: `outline` in glyph space, `gm` mapping it to user
    /// space. The outline is the font's shared copy, so a device may cache
    /// what it draws by its address (D72).
    fn fill_glyph(
        &mut self,
        outline: &Rc<Path>,
        gm: &Matrix,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()> {
        self.fill_path(&outline.transform(gm), FillRule::NonZero, ctm, paint)
    }
    /// Intersect the clip with `path`; undone by [`Device::pop_clip`].
    fn clip_path(&mut self, path: &Path, rule: FillRule, ctm: &Matrix) -> Result<()>;
    fn pop_clip(&mut self);
    /// Intersect the clip with the outline of `path` stroked in `style`.
    fn clip_stroke(&mut self, path: &Path, style: &StrokeStyle, ctm: &Matrix) -> Result<()>;
    /// Paint a shading, in the space `ctm` maps, over the whole clip.
    fn fill_shading(&mut self, shading: &Shading, ctm: &Matrix, alpha: f64) -> Result<()>;
    /// Repeat `tile` over the whole clip: `cell` maps the unit square to
    /// one cell, and the raster wraps in both directions.
    fn fill_tiles(&mut self, tile: &Raster, cell: &Matrix, alpha: f64) -> Result<()>;
    /// The area drawing can reach, in device pixels `[x0 y0 x1 y1]`;
    /// `None` when unknown.
    fn device_area(&self) -> Option<[f64; 4]> {
        None
    }
    /// Draw an image over the unit square that `ctm` maps (§8.9.4), at
    /// constant alpha.
    fn fill_image(&mut self, image: &Raster, ctm: &Matrix, alpha: f64) -> Result<()>;
    /// Paint `paint` through a stencil mask over the unit square.
    fn fill_image_mask(&mut self, mask: &Raster, ctm: &Matrix, paint: &Paint) -> Result<()>;
    /// Page default user space → device pixels, so images can be decoded
    /// at the size they're drawn; `None` keeps their full resolution.
    fn pixel_matrix(&self) -> Option<Matrix> {
        None
    }
    /// Page default user space → the pixels images are decoded for:
    /// [`Device::pixel_matrix`] unless the device keeps images at their
    /// full resolution (`None`), as SVG and PDF output do (D152).
    fn image_matrix(&self) -> Option<Matrix> {
        self.pixel_matrix()
    }
    /// Most tiling-pattern cells drawn one by one before the pattern is
    /// drawn into a tile and repeated; `None` for the interpreter's
    /// default. The vector devices replay more, as vectors (D152).
    fn replayed_cells(&self) -> Option<f64> {
        None
    }
    /// Bytes still free under the render limit, for decoded images.
    fn spare_bytes(&self) -> usize {
        usize::MAX
    }
    /// The canvas size in pixels, for drawing soft masks at its
    /// resolution (#121); `None` when the device has no canvas.
    fn canvas_size(&self) -> Option<(u32, u32)> {
        None
    }
    /// Start a transparency group (#121): drawing goes into a layer until
    /// [`Device::end_group`]. An isolated group starts transparent, a
    /// non-isolated one from the backdrop. `false` when no layer could be
    /// made (drawing then goes straight to the canvas, and `end_group`
    /// must not be called).
    fn begin_group(&mut self, isolated: bool) -> bool {
        let _ = isolated;
        false
    }
    /// Composite the innermost group onto what's below with `blend`, at
    /// opacity `alpha` times `mask` where given.
    fn end_group(&mut self, blend: Blend, alpha: f64, mask: Option<&Rc<Mask>>) {
        let _ = (blend, alpha, mask);
    }
    /// Multiply everything drawn from now on by a soft mask (#121), or
    /// stop doing so with `None`.
    fn set_soft_mask(&mut self, mask: Option<Rc<Mask>>) {
        let _ = mask;
    }
}

/// Page default user space → displayed page points (y down), and the
/// displayed size.
fn display_matrix(frame: &DisplayFrame) -> (Matrix, f64, f64) {
    let o = frame.to_display(0.0, 0.0);
    let x = frame.to_display(1.0, 0.0);
    let y = frame.to_display(0.0, 1.0);
    let m = [x.0 - o.0, x.1 - o.1, y.0 - o.0, y.1 - o.1, o.0, o.1];
    let (w, h) = frame.size();
    (m, w, h)
}

/// Page `index`, page default user space → displayed points (y down), and
/// the displayed size, for the vector devices (D152); `opts` checked.
pub(crate) fn vector_page(
    doc: &Document,
    index: usize,
    opts: &VectorOptions,
) -> Result<(crate::pagetree::Page, Matrix, (f64, f64))> {
    let bad = |m: &str| Error::new(ErrorKind::InvalidArgument, m.to_owned());
    if !(opts.raster_dpi.is_finite() && opts.raster_dpi > 0.0 && opts.raster_dpi <= 2400.0) {
        return Err(bad("raster dpi must be greater than 0 and at most 2400"));
    }
    let page = doc
        .page_tree()?
        .pages
        .get(index)
        .cloned()
        .ok_or_else(|| bad("page index out of range"))?;
    let frame = DisplayFrame::of(doc, &page);
    let (to_display, dw, dh) = display_matrix(&frame);
    if !(dw > 0.0 && dh > 0.0 && dw.is_finite() && dh.is_finite()) {
        return Err(bad("page has no area"));
    }
    Ok((page, to_display, (dw, dh)))
}

/// What rendering keeps between pages and renders of one document (D74):
/// its fonts, with their glyph outlines, and rasterised glyphs. Pass the
/// same cache to [`Document::render_page_with`] for every render of a
/// document; it empties itself when the document is edited or the
/// substitute fonts change. Decoded images are kept on the document
/// itself (D73).
#[derive(Default)]
pub struct RenderCache {
    /// The document's stamp, and the substitute fonts' identity and stamp,
    /// that the contents were made with.
    key: Option<(u64, usize, u64)>,
    fonts: interp::FontCache,
    glyphs: draw::GlyphCache,
}

impl RenderCache {
    /// Most fonts kept; past this the cache starts afresh.
    const MAX_FONTS: usize = 512;

    pub fn new() -> RenderCache {
        RenderCache::default()
    }

    /// Drop everything held.
    pub fn clear(&mut self) {
        self.key = None;
        self.fonts.clear();
        self.glyphs.clear();
    }
}

impl std::fmt::Debug for RenderCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RenderCache({} fonts)", self.fonts.len())
    }
}

impl Document {
    /// Render page `index` (0-based) as shown: the CropBox, after
    /// `/Rotate`, scaled by `/UserUnit` (D62). Paths, text, images,
    /// shadings and patterns are drawn so far (see [`crate::render`]); text in a font that isn't embedded
    /// needs a substitute in [`RenderOptions::fonts`]. Output will change
    /// as rendering fills in.
    pub fn render_page(&self, index: usize, opts: &RenderOptions) -> Result<Pixmap> {
        self.render_page_with(index, opts, &mut RenderCache::new())
    }

    /// [`Document::render_page`], keeping fonts and glyphs in `cache` for
    /// later renders of this document (D74).
    pub fn render_page_with(
        &self,
        index: usize,
        opts: &RenderOptions,
        cache: &mut RenderCache,
    ) -> Result<Pixmap> {
        let _op = self.operation();
        let key = (self.stamp(), opts.fonts.identity(), opts.fonts.stamp());
        if cache.key != Some(key) || cache.fonts.len() > RenderCache::MAX_FONTS {
            cache.clear();
            cache.key = Some(key);
        }
        let bad = |m: &str| Error::new(ErrorKind::InvalidArgument, m.to_owned());
        let page = self
            .page_tree()?
            .pages
            .get(index)
            .cloned()
            .ok_or_else(|| bad("page index out of range"))?;
        let frame = DisplayFrame::of(self, &page);
        let (to_display, dw, dh) = display_matrix(&frame);
        if !(dw > 0.0 && dh > 0.0 && dw.is_finite() && dh.is_finite()) {
            return Err(bad("page has no area"));
        }
        let positive = |v: f64| v.is_finite() && v > 0.0;
        let scale = match (opts.width, opts.height) {
            (Some(w), Some(h)) => (f64::from(w) / dw).min(f64::from(h) / dh),
            (Some(w), None) => f64::from(w) / dw,
            (None, Some(h)) => f64::from(h) / dh,
            (None, None) => match opts.dpi {
                Some(d) if positive(d) => d / 72.0,
                Some(_) => return Err(bad("dpi must be positive")),
                None if positive(opts.scale) => opts.scale,
                None => return Err(bad("scale must be positive")),
            },
        };
        if !positive(scale) {
            return Err(bad("width and height must be positive"));
        }
        let side = |v: f64| (v * scale - 1e-6).ceil().clamp(1.0, MAX_SIDE) as u32;
        let (pw, ph) = (side(dw), side(dh));
        let base = [
            to_display[0] * scale,
            to_display[1] * scale,
            to_display[2] * scale,
            to_display[3] * scale,
            to_display[4] * scale,
            to_display[5] * scale,
        ];
        let [r, g, b] = opts.background;
        let has_alpha = matches!(opts.format, PixelFormat::Rgba | PixelFormat::GrayAlpha);
        let bg = if opts.transparent && has_alpha {
            [0.0; 4]
        } else {
            [r, g, b, 1.0]
        };
        let mut dev = draw::DrawDevice::new(pw, ph, base, bg, opts.max_bytes)?;
        dev.glyphs = std::mem::take(&mut cache.glyphs);
        let run = interp::run_page(
            self,
            &page,
            &mut dev,
            &opts.fonts,
            &mut cache.fonts,
            opts.annotations,
            &opts.codecs,
        );
        cache.glyphs = std::mem::take(&mut dev.glyphs);
        run?;
        let mut rgba = std::mem::take(&mut dev.data);
        // Over an opaque background every pixel stays opaque, so there is
        // nothing to unpremultiply.
        if bg[3] < 1.0 {
            draw::unpremultiply(&mut rgba);
        }
        let channels = opts.format.channels();
        let data = match opts.format {
            PixelFormat::Rgba => rgba,
            fmt => convert(&rgba, fmt, channels),
        };
        Ok(Pixmap {
            width: pw,
            height: ph,
            stride: (pw as usize).saturating_mul(channels),
            format: opts.format,
            data,
        })
    }
}

/// RGBA → another format. Writes into a buffer of the final size, a fixed
/// number of bytes per pixel, so the loops stay free of reallocation
/// checks (per-pixel `extend_from_slice` cost about 2 ms a 1.5× page in
/// WASM).
fn convert(rgba: &[u8], fmt: PixelFormat, channels: usize) -> Vec<u8> {
    let px = rgba.as_chunks::<4>().0;
    let gray = |&[r, g, b, _]: &[u8; 4]| {
        (0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b) + 0.5) as u8
    };
    let mut out = vec![0u8; px.len().saturating_mul(channels)];
    match fmt {
        PixelFormat::Rgb => {
            for (o, p) in out.as_chunks_mut::<3>().0.iter_mut().zip(px) {
                let [r, g, b, _] = *p;
                *o = [r, g, b];
            }
        }
        PixelFormat::Gray => {
            for (o, p) in out.iter_mut().zip(px) {
                *o = gray(p);
            }
        }
        PixelFormat::GrayAlpha => {
            for (o, p) in out.as_chunks_mut::<2>().0.iter_mut().zip(px) {
                *o = [gray(p), p[3]];
            }
        }
        PixelFormat::Rgba => {
            for (o, p) in out.as_chunks_mut::<4>().0.iter_mut().zip(px) {
                *o = *p;
            }
        }
    }
    out
}

/// A JPEG decoded as images are drawn (gray, RGB or CMYK, Adobe YCCK
/// turned to CMYK): width, height, components and samples. For the gray
/// image conversion (D147), so its gray matches the page.
pub(crate) fn decode_jpeg(raw: &[u8]) -> Option<(usize, usize, usize, Vec<u8>)> {
    let (w, h, n, px, _) = image::jpeg(raw, 1)?;
    Some((w, h, n, px))
}
