//! Rendering pages to pixels (D62; umbrella #79).
//!
//! The interpreter ([`interp`], #113) reads a page's content and drives a
//! [`Device`]; [`draw::DrawDevice`] (#114) rasterises into a pixmap. This
//! first stage draws paths: fills, strokes, clipping, device, CalGray,
//! CalRGB, ICC-based (under the rendering intent, and DeviceCMYK through
//! the output intent's profile, D184), Lab, Indexed colour, constant alpha, and form XObjects, plus text in
//! embedded fonts and Type 3 fonts (#115), and in fonts that aren't
//! embedded through substitutes the caller registers in a [`FontSet`]
//! (#116, D66), images (#117, D67; CCITT D110, and JBIG2 and JPEG 2000
//! through [`crate::codecs::Codecs`], D112, D113), shadings and patterns (#120, D69), and transparency (#121,
//! D78): groups, soft masks and blend modes (on a page that needs it,
//! before the paper goes under, D266), and annotations' appearance
//! streams (#122, D91). Group colour spaces (Gray and CMYK page and
//! isolated groups, D188) are blended and shown in their gamut; knockout
//! groups (D196) are drawn; overprint simulation, the page group's own
//! `/K`, and graphics-state transfer functions (`/TR`, `/TR2`) are not.
//!
//! The module depends on the rest of the crate only through `Document`,
//! the content parser and object types, so it can move to its own WASM
//! module if the bundle budget calls for it (D62, option 6).

mod blend;
mod cbz;
pub(crate) mod colour;
mod draw;
pub(crate) mod encode;
pub(crate) mod fonts;
pub(crate) mod function;
mod gamut;
pub(crate) mod icc;
mod image;
mod interp;
#[cfg(feature = "tables")]
pub(crate) mod lines;
pub(crate) mod oc;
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

/// A hasher for the renderer's per-glyph caches (D233): one multiply a
/// word. SipHash was 6% of drawing a text page, and these keys (addresses,
/// matrices, codes) aren't chosen by anyone who would gain from collisions
/// beyond making one render slower. Lookups only: nothing iterates these
/// maps, so the order they'd give can't change output.
#[derive(Default)]
pub(crate) struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        // hashbrown takes the bucket from the low bits and a tag from the
        // top 7: fold the high bits down so both depend on every word.
        self.0 ^ (self.0 >> 29)
    }

    fn write(&mut self, bytes: &[u8]) {
        let (words, tail) = bytes.as_chunks::<8>();
        for w in words {
            self.write_u64(u64::from_le_bytes(*w));
        }
        for b in tail {
            self.write_u64(u64::from(*b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_u8(&mut self, n: u8) {
        self.write_u64(u64::from(n));
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

/// A map keyed through [`FastHasher`].
pub(crate) type FastMap<K, V> =
    std::collections::HashMap<K, V, std::hash::BuildHasherDefault<FastHasher>>;

use crate::content::Matrix;
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::ObjId;
use crate::redact::DisplayFrame;

pub(crate) use blend::Blend;
pub(crate) use colour::DeviceColour;
pub(crate) use draw::Mask;
pub(crate) use gamut::GroupSpace;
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
    /// Render only this part of the page: `[x, y, width, height]` in pixels
    /// of the whole page at the chosen size, from its top left (plan 3.2).
    /// The result is that rectangle, `width` × `height`.
    pub region: Option<[u32; 4]>,
    /// Layers shown (`true`) or hidden for this render only, over the
    /// document's default configuration; the document isn't changed
    /// (D283). Empty by default. Applied exactly as given: pass choices
    /// through [`Document::layer_choices`] to honour radio button groups.
    pub layers: Vec<(ObjId, bool)>,
    /// Paint the text; on by default. False draws the page without it, as a
    /// background to set other text over; text in a clipping mode still
    /// clips.
    pub text: bool,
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
            region: None,
            layers: Vec::new(),
            text: true,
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

impl Pixmap {
    /// A pixmap of `data` laid out as `layout` says, such as a buffer
    /// [`Document::render_page_into`] filled.
    pub fn from_layout(layout: PixmapLayout, data: Vec<u8>) -> Pixmap {
        Pixmap {
            width: layout.width,
            height: layout.height,
            stride: layout.stride,
            format: layout.format,
            data,
        }
    }
}

/// A rendered page's size and pixel layout, without the pixels: what
/// [`Document::render_page_into`] returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PixmapLayout {
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: usize,
    pub format: PixelFormat,
}

/// How a path is painted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Paint {
    pub colour: DeviceColour,
    /// Constant alpha (`/ca` or `/CA`).
    pub alpha: f64,
}

/// Decoded image XObjects kept on the document between renders (D73), by
/// object and the reductions they were decoded with (plan 2.9), up to
/// [`ImageCache::MAX_BYTES`]. A raster serves every size and budget that
/// decode the image the same way, so a zoom reuses it until the image's
/// reduction changes.
#[derive(Default)]
pub(crate) struct ImageCache {
    map: std::collections::HashMap<crate::object::ObjId, Vec<(image::Reduced, Arc<image::Raster>)>>,
    bytes: usize,
}

impl std::fmt::Debug for ImageCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ImageCache({} images, {} bytes)",
            self.map.values().map(Vec::len).sum::<usize>(),
            self.bytes
        )
    }
}

impl ImageCache {
    /// Most bytes of decoded images kept per document.
    pub(crate) const MAX_BYTES: usize = 64 * 1024 * 1024;

    /// Image `id` as decoding it at `fit` within `budget` would give it.
    fn get(
        &self,
        id: crate::object::ObjId,
        fit: Option<(f64, f64)>,
        budget: usize,
        intent: colour::Intent,
    ) -> Option<Arc<image::Raster>> {
        self.map
            .get(&id)?
            .iter()
            .find(|(u, _)| u.fits(fit, budget, intent))
            .map(|(_, r)| Arc::clone(r))
    }

    /// Keep `r`, decoded with `used`, emptying the cache first if it would
    /// grow past its limit.
    fn insert(&mut self, id: crate::object::ObjId, used: image::Reduced, r: &Arc<image::Raster>) {
        if r.bytes() > Self::MAX_BYTES {
            return;
        }
        if self.bytes.saturating_add(r.bytes()) > Self::MAX_BYTES {
            self.map.clear();
            self.bytes = 0;
        }
        self.bytes = self.bytes.saturating_add(r.bytes());
        let list = self.map.entry(id).or_default();
        if let Some(old) = list.iter_mut().find(|(u, _)| *u == used) {
            self.bytes = self.bytes.saturating_sub(old.1.bytes());
            old.1 = Arc::clone(r);
        } else {
            list.push((used, Arc::clone(r)));
        }
    }
}

/// Parsed content streams kept on the document between renders (plan
/// 3.4b): a page's joined contents by page object, and form XObjects and
/// Type 3 glyph procedures by stream object, up to
/// [`ContentCache::MAX_BYTES`] (an estimate of the parsed operations'
/// size). Cleared on every edit, like [`ImageCache`].
#[derive(Default)]
pub(crate) struct ContentCache {
    /// By page object, with the page's `/Contents` as it was then.
    pages: std::collections::HashMap<
        crate::object::ObjId,
        (Option<crate::object::Object>, Arc<Vec<crate::content::Op>>),
    >,
    streams: std::collections::HashMap<crate::object::ObjId, Arc<Vec<crate::content::Op>>>,
    bytes: usize,
}

impl std::fmt::Debug for ContentCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ContentCache({} pages, {} streams, {} bytes)",
            self.pages.len(),
            self.streams.len(),
            self.bytes
        )
    }
}

impl ContentCache {
    /// Most bytes of parsed content kept per document.
    pub(crate) const MAX_BYTES: usize = 32 * 1024 * 1024;

    fn page(
        &self,
        id: crate::object::ObjId,
        contents: Option<&crate::object::Object>,
    ) -> Option<Arc<Vec<crate::content::Op>>> {
        let (c, ops) = self.pages.get(&id)?;
        (c.as_ref() == contents).then(|| Arc::clone(ops))
    }

    fn stream(&self, id: crate::object::ObjId) -> Option<Arc<Vec<crate::content::Op>>> {
        self.streams.get(&id).cloned()
    }

    fn insert_page(
        &mut self,
        id: crate::object::ObjId,
        contents: Option<&crate::object::Object>,
        ops: &Arc<Vec<crate::content::Op>>,
    ) {
        if self.make_room(ops) {
            self.pages.insert(id, (contents.cloned(), Arc::clone(ops)));
        }
    }

    fn insert_stream(&mut self, id: crate::object::ObjId, ops: &Arc<Vec<crate::content::Op>>) {
        if self.make_room(ops) {
            self.streams.insert(id, Arc::clone(ops));
        }
    }

    /// Count `ops` in, emptying the cache first if they'd take it past its
    /// limit; false when they're too big to keep at all.
    fn make_room(&mut self, ops: &[crate::content::Op]) -> bool {
        let n = ops_bytes(ops);
        if n > Self::MAX_BYTES {
            return false;
        }
        if self.bytes.saturating_add(n) > Self::MAX_BYTES {
            self.pages.clear();
            self.streams.clear();
            self.bytes = 0;
        }
        self.bytes = self.bytes.saturating_add(n);
        true
    }
}

/// About how many bytes parsed operations take.
fn ops_bytes(ops: &[crate::content::Op]) -> usize {
    use crate::content::Op;
    use crate::object::Object;
    fn obj(o: &Object) -> usize {
        let own = match o {
            Object::Name(n) => n.as_bytes().len(),
            Object::String(s) => s.bytes.len(),
            Object::Array(a) => a.iter().fold(0usize, |n, o| n.saturating_add(obj(o))),
            Object::Dict(d) => d.iter().fold(0usize, |n, (k, v)| {
                n.saturating_add(k.as_bytes().len()).saturating_add(obj(v))
            }),
            Object::Stream(s) => s.dict.len().saturating_mul(64),
            _ => 0,
        };
        own.saturating_add(std::mem::size_of::<Object>())
    }
    ops.iter().fold(0, |n, op| {
        let own = match op {
            Op::Op { operator, operands } => operands
                .iter()
                .fold(operator.len(), |n, o| n.saturating_add(obj(o))),
            Op::InlineImage(ii) => ii.dict.iter().fold(ii.data.len(), |n, (k, v)| {
                n.saturating_add(k.as_bytes().len()).saturating_add(obj(v))
            }),
        };
        n.saturating_add(own)
            .saturating_add(std::mem::size_of::<Op>())
    })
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
    /// The work drawing has done since this was last asked, in the units
    /// of `Limits::max_work`; the interpreter counts it against the limit.
    fn take_work(&mut self) -> u64 {
        0
    }
    /// What is left of the work limit, for a call that draws much (a mesh
    /// shading) to stop by.
    fn work_room(&mut self, room: u64) {
        let _ = room;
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
    /// The part of the canvas the device holds, `[x0 y0 x1 y1]` in canvas
    /// pixels (plan 3.2); `None` when it holds all of it.
    fn window(&self) -> Option<[i32; 4]> {
        None
    }
    /// Start a transparency group (#121): drawing goes into a layer until
    /// [`Device::end_group`]. An isolated group starts transparent, a
    /// non-isolated one from the backdrop. `space` is the colour space of
    /// an isolated group's `/CS`, which the group blends and is shown in
    /// (§11.6.6, D188); `None` inherits the space in force. `false` when
    /// no layer could be made (drawing then goes straight to the canvas,
    /// and `end_group` must not be called).
    fn begin_group(&mut self, isolated: bool, space: Option<&GroupSpace>) -> bool {
        let _ = (isolated, space);
        false
    }
    /// The page has a transparency group in a Gray or CMYK space (§11.4.7,
    /// D188): blends in the page's content happen in it. Called before the
    /// content runs.
    fn page_group(&mut self, space: &GroupSpace) {
        let _ = space;
    }
    /// The page's content is done: show what it drew as the page group's
    /// space can (D188), and put a page drawn as an isolated group on its
    /// paper (D266). Called on every page, before annotations.
    fn end_page_group(&mut self) {}
    /// Whether a non-isolated group in Normal blending, at alpha 1 and
    /// without a soft mask, may be drawn straight onto what's below
    /// instead of into a layer: compositing such a layer copies it back
    /// unchanged, so the pixels are the same. The vector devices keep
    /// every group.
    fn flattens_plain_groups(&self) -> bool {
        false
    }
    /// Composite the innermost group onto what's below with `blend`, at
    /// opacity `alpha` times `mask` where given.
    fn end_group(&mut self, blend: Blend, alpha: f64, mask: Option<&Rc<Mask>>) {
        let _ = (blend, alpha, mask);
    }
    /// The group just begun is a knockout group (`/K true`, §11.4.6.2,
    /// D196). Only the raster device draws them.
    fn knockout_group(&mut self) {}
    /// Whether the innermost group is a knockout group: each object
    /// painted in it is then drawn into a layer of its own at opacity 1
    /// and composited with [`Device::end_element`], and a group nested in
    /// it is one element.
    fn in_knockout(&self) -> bool {
        false
    }
    /// [`Device::end_group`] for a layer holding one object painted at
    /// opacity 1 inside a knockout group: its alpha is the object's shape,
    /// and `alpha` is the opacity it was painted at.
    fn end_element(&mut self, blend: Blend, alpha: f64) {
        self.end_group(blend, alpha, None);
    }
    /// Multiply everything drawn from now on by a soft mask (#121), or
    /// stop doing so with `None`.
    fn set_soft_mask(&mut self, mask: Option<Rc<Mask>>) {
        let _ = mask;
    }
    /// Whether soft masks may be drawn only over what is painted through
    /// them, and grown as painting needs (render-speed plan 2.4). The
    /// vector devices write each mask out whole, so draw it over the clip
    /// when it is set.
    fn lazy_soft_masks(&self) -> bool {
        false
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
    doc.start_page(page.id);
    let frame = DisplayFrame::of(doc, &page);
    let (to_display, dw, dh) = display_matrix(&frame);
    if !(dw > 0.0 && dh > 0.0 && dw.is_finite() && dh.is_finite()) {
        return Err(bad("page has no area"));
    }
    // What is rasterised is drawn at `raster_dpi`: those pixels add to the
    // work limit, as a render's do.
    let res = opts.raster_dpi / 72.0;
    let pixels = (dw * res * dh * res).min((opts.max_bytes / 4) as f64);
    doc.allow_pixels(pixels as u64);
    Ok((page, to_display, (dw, dh)))
}

/// What rendering keeps between pages and renders of one document (D74):
/// its fonts, with their glyph outlines, and rasterised glyphs. Pass the
/// same cache to [`Document::render_page_with`] for every render of a
/// document; it empties itself when the document is edited, the
/// substitute fonts change or [`Codecs`](crate::Codecs) gains or loses font
/// instructions. Decoded images are kept on the document
/// itself (D73).
#[derive(Default)]
pub struct RenderCache {
    /// The document's stamp, the substitute fonts' identity and stamp, and
    /// whether instructions ran, that the contents were made with.
    key: Option<(u64, usize, u64, bool)>,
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
        let mut data = Vec::new();
        let l = self.render_page_into(index, opts, cache, &mut data)?;
        Ok(Pixmap::from_layout(l, data))
    }

    /// [`Document::render_page_with`], writing the pixels into `buf`
    /// (D159): its contents are replaced and its allocation is reused, so
    /// rendering page after page into the same `buf` allocates once. The
    /// page is drawn in `buf` and converted to `opts.format` there, without
    /// a second buffer. On error `buf` is left empty.
    pub fn render_page_into(
        &self,
        index: usize,
        opts: &RenderOptions,
        cache: &mut RenderCache,
        buf: &mut Vec<u8>,
    ) -> Result<PixmapLayout> {
        let _op = self.operation();
        let key = (
            self.stamp(),
            opts.fonts.identity(),
            opts.fonts.stamp(),
            opts.codecs.has_font_instructions(),
        );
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
        self.start_page(page.id);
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
        let i = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let whole = raster::IRect::new(0, 0, i(pw), i(ph));
        // The page is drawn as a whole, into a canvas holding only the
        // region: its pixels are exactly the whole page's there (plan 3.2).
        let win = match opts.region {
            None => whole,
            Some([x, y, w, h]) => {
                let fits = |at: u32, len: u32, side: u32| {
                    len > 0 && at.checked_add(len).is_some_and(|end| end <= side)
                };
                if !(fits(x, w, pw) && fits(y, h, ph)) {
                    return Err(bad("region must be a non-empty part of the page"));
                }
                raster::IRect::new(i(x), i(y), i(x.saturating_add(w)), i(y.saturating_add(h)))
            }
        };
        let [r, g, b] = opts.background;
        let has_alpha = matches!(opts.format, PixelFormat::Rgba | PixelFormat::GrayAlpha);
        let bg = if opts.transparent && has_alpha {
            [0.0; 4]
        } else {
            [r, g, b, 1.0]
        };
        self.allow_render((win.width() as u64).saturating_mul(win.height() as u64));
        // Blend modes that would show the paper through: the page is drawn
        // on a clear canvas and put on the paper afterwards (§11.4.7, D266).
        let isolate = bg[3] >= 1.0 && interp::blends_with_paper(self, &page, bg == [1.0; 4])?;
        let mut dev = draw::DrawDevice::with_window(
            whole,
            win,
            base,
            bg,
            opts.max_bytes,
            std::mem::take(buf),
        )?;
        if isolate {
            dev.isolate_page();
        }
        let (pw, ph) = (dev.width, dev.height);
        dev.glyphs = std::mem::take(&mut cache.glyphs);
        let run = interp::run_page(
            self,
            &page,
            &mut dev,
            &opts.fonts,
            &mut cache.fonts,
            opts.annotations,
            &opts.codecs,
            &opts.layers,
            opts.text,
        );
        cache.glyphs = std::mem::take(&mut dev.glyphs);
        run?;
        *buf = std::mem::take(&mut dev.data);
        // Over an opaque background every pixel stays opaque, so there is
        // nothing to unpremultiply.
        if bg[3] < 1.0 {
            draw::unpremultiply(buf);
        }
        convert_in_place(buf, opts.format);
        Ok(PixmapLayout {
            width: pw,
            height: ph,
            stride: (pw as usize).saturating_mul(opts.format.channels()),
            format: opts.format,
        })
    }
}

/// RGBA → `fmt`, in place: every other format is narrower, so each pixel
/// is written at or before where it was read, and `buf` is then truncated.
// Indices stay below `buf.len()`, a `Vec` length.
#[allow(clippy::arithmetic_side_effects)]
fn convert_in_place(buf: &mut Vec<u8>, fmt: PixelFormat) {
    let n = buf.len() / 4;
    match fmt {
        PixelFormat::Rgba => return,
        PixelFormat::Rgb => rgba_to_rgb(buf),
        PixelFormat::Gray | PixelFormat::GrayAlpha => {
            let alpha = fmt == PixelFormat::GrayAlpha;
            // Gray alone, as scans are read: most of it by the block.
            let done = if alpha { 0 } else { gray_blocks(buf) };
            // Most pixels are the same as the one before: its gray is kept.
            let (mut last, mut gray) = ([0; 4], 0);
            for i in done..n {
                let Some(&px) = buf.get(i * 4..i * 4 + 4).and_then(|p| p.as_array()) else {
                    break;
                };
                if px != last {
                    gray = gray_of(px);
                    last = px;
                }
                let w = if alpha { i * 2 } else { i };
                if let Some(d) = buf.get_mut(w) {
                    *d = gray;
                }
                if alpha && let Some(d) = buf.get_mut(w + 1) {
                    *d = px[3];
                }
            }
        }
    }
    buf.truncate(n.saturating_mul(fmt.channels()));
}

/// The gray of an RGBA pixel before rounding down, a half already added.
/// Not the same in integers: exact halves round either way here.
#[inline(always)]
fn luma([r, g, b, _]: [u8; 4]) -> f32 {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b) + 0.5
}

/// The gray of an RGBA pixel.
#[inline(always)]
fn gray_of(px: [u8; 4]) -> u8 {
    luma(px) as u8
}

/// [`gray_of`] for sixteen pixels: all the floats first, then the bytes,
/// which the compiler does in lanes.
#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
#[inline(always)]
fn grays(block: &[u8; 64]) -> [u8; 16] {
    let mut y = [0.0; 16];
    for (y, p) in y.iter_mut().zip(block.as_chunks::<4>().0) {
        *y = luma(*p);
    }
    let mut out = [0; 16];
    for (o, y) in out.iter_mut().zip(y) {
        // In range, so this is `y as u8`.
        *o = y as i32 as u8;
    }
    out
}

/// [`gray_of`] for sixteen pixels, four at a time: the same operations in
/// the same order.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
fn grays(block: &[u8; 64]) -> [u8; 16] {
    use core::arch::wasm32::{
        f32x4_add, f32x4_convert_i32x4, f32x4_mul, f32x4_splat, i16x8_narrow_i32x4,
        i32x4_trunc_sat_f32x4, u8x16_narrow_i16x8, u32x4_shr, u32x4_splat, u64x2,
        u64x2_extract_lane, v128, v128_and,
    };
    let four = |a: &[u8; 8], b: &[u8; 8]| {
        let v = u64x2(u64::from_le_bytes(*a), u64::from_le_bytes(*b));
        let low = |v: v128| f32x4_convert_i32x4(v128_and(v, u32x4_splat(255)));
        let part = |v: v128, k: f32| f32x4_mul(f32x4_splat(k), low(v));
        let y = f32x4_add(part(v, 0.299), part(u32x4_shr(v, 8), 0.587));
        let y = f32x4_add(y, part(u32x4_shr(v, 16), 0.114));
        i32x4_trunc_sat_f32x4(f32x4_add(y, f32x4_splat(0.5)))
    };
    let mut out = [0; 16];
    let quads = block.as_chunks::<8>().0.as_chunks::<4>().0;
    for (o, [a, b, c, d]) in out.as_chunks_mut::<8>().0.iter_mut().zip(quads) {
        let y = i16x8_narrow_i32x4(four(a, b), four(c, d));
        *o = u64x2_extract_lane::<0>(u8x16_narrow_i16x8(y, y)).to_le_bytes();
    }
    out
}

/// RGBA → gray in place, sixteen pixels a step, as far as whole blocks go;
/// returns how many pixels that is. Each block is read before its output,
/// which never reaches the next one, is written.
// Offsets within `buf`. Out of line: a little smaller, and the loop after
// it is compiled on its own.
#[inline(never)]
#[allow(clippy::arithmetic_side_effects)]
fn gray_blocks(buf: &mut [u8]) -> usize {
    let blocks = buf.len() / 64;
    for i in 0..blocks {
        let Some(&block) = buf.get(i * 64..).and_then(<[u8]>::first_chunk::<64>) else {
            break;
        };
        // Most of a page is blocks of one pixel: paper.
        let (words, _) = block.as_chunks::<8>();
        let one = words.first().map_or(0, |w| u64::from_le_bytes(*w));
        let gray =
            if one.rotate_left(32) == one && words.iter().all(|w| u64::from_le_bytes(*w) == one) {
                [gray_of((one as u32).to_le_bytes()); 16]
            } else {
                grays(&block)
            };
        if let Some(d) = buf
            .get_mut(i * 16..)
            .and_then(<[u8]>::first_chunk_mut::<16>)
        {
            *d = gray;
        }
    }
    blocks * 16
}

/// RGBA → RGB in place, four pixels (16 bytes in, 12 out) a step.
///
/// The output trails the input, so the buffer is done in blocks whose
/// output lies wholly before their input: after `g` groups of four pixels
/// the next `g / 3` groups qualify (from `g` = 3; the first three are done
/// one at a time). Splitting there gives the loop two
/// disjoint slices it can walk without bounds checks.
#[allow(clippy::arithmetic_side_effects)]
fn rgba_to_rgb(buf: &mut [u8]) {
    let n = buf.len() / 4;
    let groups = n / 4;
    let mut g = 0;
    while g < groups {
        if g < 3 {
            // The first groups' output overlaps their own input: read
            // each before writing it.
            let mut px = [0u8; 16];
            if let Some(s) = buf.get(g * 16..g * 16 + 16) {
                px.copy_from_slice(s);
            }
            if let Some(d) = buf
                .get_mut(g * 12..g * 12 + 12)
                .and_then(|d| d.as_mut_array())
            {
                pack4(&px, d);
            }
            g += 1;
            continue;
        }
        let k = (g / 3).min(groups - g);
        let (head, tail) = buf.split_at_mut(g * 16);
        let (dst, src) = (head.get_mut(g * 12..(g + k) * 12), tail.get(..k * 16));
        if let (Some(dst), Some(src)) = (dst, src) {
            for (d, s) in dst
                .as_chunks_mut::<12>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<16>().0)
            {
                pack4(s, d);
            }
        }
        g += k;
    }
    for i in groups * 4..n {
        buf.copy_within(i * 4..i * 4 + 3, i * 3);
    }
}

/// Four RGBA pixels as four RGB ones.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
fn pack4(s: &[u8; 16], d: &mut [u8; 12]) {
    use core::arch::wasm32::{i8x16_shuffle, u32x4_extract_lane, u64x2, u64x2_extract_lane};
    let (halves, _) = s.as_chunks::<8>();
    let mut p = [0; 2];
    for (p, h) in p.iter_mut().zip(halves) {
        *p = u64::from_le_bytes(*h);
    }
    let v = u64x2(p[0], p[1]);
    let v = i8x16_shuffle::<0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 3, 7, 11, 15>(v, v);
    let (low, high) = d.split_at_mut(8);
    low.copy_from_slice(&u64x2_extract_lane::<0>(v).to_le_bytes());
    high.copy_from_slice(&u32x4_extract_lane::<2>(v).to_le_bytes());
}

/// Four RGBA pixels as four RGB ones.
#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
#[inline(always)]
fn pack4(s: &[u8; 16], d: &mut [u8; 12]) {
    let mut p = [0u32; 4];
    for (p, c) in p.iter_mut().zip(s.as_chunks::<4>().0) {
        *p = u32::from_le_bytes(*c);
    }
    let [p0, p1, p2, p3] = p;
    let out = [
        (p0 & 0x00ff_ffff) | (p1 << 24),
        ((p1 >> 8) & 0xffff) | (p2 << 16),
        ((p2 >> 16) & 0xff) | (p3 << 8),
    ];
    for (d, w) in d.as_chunks_mut::<4>().0.iter_mut().zip(out) {
        *d = w.to_le_bytes();
    }
}

/// A JPEG decoded as images are drawn (gray, RGB or CMYK, Adobe YCCK
/// turned to CMYK): width, height, components and samples. For the gray
/// image conversion (D147), so its gray matches the page, and for the other
/// lossy image work (D270). A JPEG larger than `max` (width, height) is
/// refused by its header.
pub(crate) fn decode_jpeg(
    raw: &[u8],
    max: (usize, usize),
) -> Option<(usize, usize, usize, Vec<u8>)> {
    let (w, h, n, px, _) = image::jpeg(raw, 1, max)?;
    Some((w, h, n, px))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The allocating RGBA → format conversion `convert_in_place` replaced.
    fn convert(rgba: &[u8], fmt: PixelFormat) -> Vec<u8> {
        let mut out = Vec::new();
        for px in rgba.as_chunks::<4>().0 {
            let [r, g, b, a] = *px;
            let gray =
                (0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b) + 0.5) as u8;
            match fmt {
                PixelFormat::Rgb => out.extend_from_slice(&[r, g, b]),
                PixelFormat::Gray => out.push(gray),
                PixelFormat::GrayAlpha => out.extend_from_slice(&[gray, a]),
                PixelFormat::Rgba => out.extend_from_slice(&[r, g, b, a]),
            }
        }
        out
    }

    #[test]
    fn in_place_conversion_matches_copying() {
        let mut seed = 0x2545_f491_u32;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for n in (0usize..=70).chain([1000, 1003, 65_537]) {
            let mut rgba: Vec<u8> = (0..n * 4).map(|_| random() as u8).collect();
            let check = |rgba: &[u8], what: &str| {
                for fmt in [
                    PixelFormat::Rgba,
                    PixelFormat::Rgb,
                    PixelFormat::Gray,
                    PixelFormat::GrayAlpha,
                ] {
                    let mut got = rgba.to_vec();
                    convert_in_place(&mut got, fmt);
                    assert_eq!(got, convert(rgba, fmt), "{n} pixels, {what}, {fmt:?}");
                }
            };
            check(&rgba, "random");
            // A run of one colour, as most of a page is.
            let run = rgba.as_chunks_mut::<4>().0.iter_mut().skip(n / 3);
            run.take(n / 3).for_each(|p| *p = [200, 100, 50, 255]);
            check(&rgba, "a run");
            // One pixel value throughout, then with one byte of it changed.
            let px = random().to_le_bytes();
            let mut flat: Vec<u8> = px.iter().copied().cycle().take(n * 4).collect();
            check(&flat, "uniform");
            if let Some(b) = flat.get_mut(random() as usize % (n * 4).max(1)) {
                *b ^= 1 << (random() % 8);
            }
            check(&flat, "nearly uniform");
            // Eight bytes repeating that are not one pixel twice.
            let two: Vec<u8> = (0..n * 4)
                .map(|i| [9, 9, 9, 9, 200, 9, 9, 9][i % 8])
                .collect();
            check(&two, "two pixels in turn");
        }
    }

    /// Gray by the block is the formula, over a sweep of colours and every
    /// exact half, where integers would round differently.
    #[test]
    fn gray_is_the_formula_over_many_colours() {
        let mut rgba = Vec::new();
        let mut halves = 0;
        for r in 0..=255u32 {
            for g in 0..=255u32 {
                for b in 0..=255u32 {
                    let half = (299 * r + 587 * g + 114 * b + 500) % 1000 == 0;
                    halves += usize::from(half);
                    if half || (r % 5 == 0 && g % 3 == 0 && b % 7 == 0) {
                        rgba.extend_from_slice(&[r as u8, g as u8, b as u8, 255]);
                    }
                }
            }
        }
        assert!(halves > 1000, "{halves}");
        let want = convert(&rgba, PixelFormat::Gray);
        convert_in_place(&mut rgba, PixelFormat::Gray);
        assert_eq!(rgba, want);
    }
}
