//! WASM binding for the Quire PDF engine.
//!
//! This layer is deliberately thin and string/typed-array based (no `js-sys`):
//! errors and warnings cross the boundary as JSON strings, and the public JS
//! API (D17) in `js/api.js` turns them into `QuireError` and plain objects.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use quire_pdf::{
    AnnotFlatten, AnnotKind, Annotation, DigestAlgorithm, Document, Error, ErrorKind, FieldValue,
    FlattenOptions, ImageJob, ImageOptions, ImagesOptions, LimitKind, Limits, MergeInput,
    MergeOptions, ObjId, OpenOptions, OutlineItem, OutlineTarget, PageSize, Pixmap,
    PreparedSignature, SaveOptions, SignOptions, Sink, TextOptions, View, Warning,
};
use quire_pdf::{AttachOptions, AttachmentSource};
use quire_pdf::{
    Bilevel, CidMaps, Codecs, FontSet, FontSlot, JpxImage, LabelStyle, PageLabelRange, PixelFormat,
    PlacedGlyphs, RenderCache, RenderOptions,
};
use quire_pdf::{EncryptMethod, Encryption, ImposeOptions, PageBox, Permissions, Rect, Resize};
use wasm_bindgen::prelude::*;

/// Engine version string.
#[wasm_bindgen]
pub fn version() -> String {
    quire_pdf::version().to_string()
}

thread_local! {
    /// The layer choices of the next render (D283).
    static LAYERS: RefCell<Vec<(ObjId, bool)>> = const { RefCell::new(Vec::new()) };
    /// Substitute fonts for every render in this instance (#116).
    static FONTS: RefCell<FontSet> = RefCell::new(FontSet::new());
    /// CID → Unicode maps for every document opened later in this
    /// instance (#125, D107).
    static CID_MAPS: RefCell<CidMaps> = RefCell::new(CidMaps::new());
    /// Whether a JBIG2 decoder from the codecs module is registered
    /// (D68, D112).
    static JBIG2: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a JPEG 2000 decoder from the codecs module is registered
    /// (D113).
    static JPX: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a WebP decoder from the codecs module is registered (D145).
    static WEBP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the TrueType instructions module is registered (D303).
    static INSTRUCTIONS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// The codecs module's decoders, the shaping module's shaper and the
// instructions module, registered on the JS side (`registerCodecs`,
// `registerShaper`, `registerFontInstructions`) and called synchronously
// from here (D68, D273, D303).
#[wasm_bindgen(raw_module = "./codecs-hook.js")]
extern "C" {
    /// The page as `[width u32 LE, height u32 LE, rows…]`, or undefined.
    #[wasm_bindgen(js_name = jbig2Decode)]
    fn js_jbig2(data: &[u8], globals: &[u8]) -> Option<Vec<u8>>;
    /// The image as [`JpxImage::to_bytes`] writes it, or undefined.
    #[wasm_bindgen(js_name = jpxDecode)]
    fn js_jpx(data: &[u8], palette: bool, scale: u32) -> Option<Vec<u8>>;
    /// The image as [`JpxImage::to_bytes`] writes it, or undefined.
    #[wasm_bindgen(js_name = webpDecode)]
    fn js_webp(data: &[u8], max: f64) -> Option<Vec<u8>>;
    /// The lines as [`quire_pdf::Shaper`] gives them, or undefined.
    #[wasm_bindgen(js_name = shapeText)]
    fn js_shape(font: &[u8], index: u32, text: &str, max: f64, size: f64) -> Option<Vec<u8>>;
    /// The id the instructions module's glyphs of `font` are asked for by,
    /// or 0.
    #[wasm_bindgen(js_name = openFont)]
    fn js_open_font(font: &[u8]) -> u32;
    /// A glyph as [`quire_pdf::PlacedGlyphs`] gives it, or undefined.
    #[wasm_bindgen(js_name = placeGlyph)]
    fn js_place_glyph(id: u32, gid: u16) -> Option<Vec<u8>>;
    #[wasm_bindgen(js_name = freeFont)]
    fn js_free_font(id: u32);
}

/// A font the instructions module has open, closed with the renderer's font.
struct OpenFont(u32);

impl OpenFont {
    fn glyph(&self, gid: u16) -> Option<Vec<u8>> {
        js_place_glyph(self.0, gid)
    }
}

impl Drop for OpenFont {
    fn drop(&mut self) {
        js_free_font(self.0);
    }
}

fn font_instructions(font: &[u8]) -> Option<Arc<PlacedGlyphs>> {
    let id = js_open_font(font);
    if id == 0 {
        return None;
    }
    let font = OpenFont(id);
    Some(Arc::new(move |gid| font.glyph(gid)))
}

/// Whether renders use the registered codecs module's JBIG2 decoder.
#[wasm_bindgen(js_name = setJbig2Codec)]
pub fn set_jbig2_codec(on: bool) {
    JBIG2.with(|j| j.set(on));
}

/// Whether renders use the registered codecs module's JPEG 2000 decoder.
#[wasm_bindgen(js_name = setJpxCodec)]
pub fn set_jpx_codec(on: bool) {
    JPX.with(|j| j.set(on));
}

/// Whether opens use the registered codecs module's WebP decoder.
#[wasm_bindgen(js_name = setWebpCodec)]
pub fn set_webp_codec(on: bool) {
    WEBP.with(|j| j.set(on));
}

/// Whether renders use the registered instructions module.
#[wasm_bindgen(js_name = setFontInstructions)]
pub fn set_font_instructions(on: bool) {
    INSTRUCTIONS.with(|i| i.set(on));
}

/// The codecs to open and render with: the registered modules', if any.
/// The shaper is looked for when text is written, so one registered later
/// reaches documents already open.
fn codecs() -> Codecs {
    let mut c = Codecs::none().with_shaper(js_shape);
    if INSTRUCTIONS.with(std::cell::Cell::get) {
        c = c.with_font_instructions(font_instructions);
    }
    if WEBP.with(std::cell::Cell::get) {
        // `max` as f64: exact up to 2^53, far past any limit.
        #[allow(clippy::cast_precision_loss)]
        let f = |data: &[u8], max: u64| JpxImage::from_bytes(&js_webp(data, max as f64)?);
        c = c.with_webp(f);
    }
    if JPX.with(std::cell::Cell::get) {
        c = c.with_jpx(|data, opts| {
            let scale = u32::try_from(opts.scale).unwrap_or(1);
            JpxImage::from_bytes(&js_jpx(data, opts.palette, scale)?)
        });
    }
    if !JBIG2.with(std::cell::Cell::get) {
        return c;
    }
    c.with_jbig2(|data, globals| {
        let out = js_jbig2(data, globals)?;
        let word = |i: usize| -> Option<usize> {
            let b: [u8; 4] = out.get(i..i.checked_add(4)?)?.try_into().ok()?;
            usize::try_from(u32::from_le_bytes(b)).ok()
        };
        Some(Bilevel {
            width: word(0)?,
            height: word(4)?,
            data: out.get(8..)?.to_vec(),
        })
    })
}

/// Register a CID → Unicode CMap such as Adobe's `Adobe-Japan1-UCS2`, or a
/// code → CID CMap such as `90ms-RKSJ-H` (#268). Returns its collection
/// (`Adobe-Japan1`) or the CMap's name.
#[wasm_bindgen(js_name = registerCidMap)]
pub fn register_cid_map(data: &[u8]) -> Result<String, JsValue> {
    CID_MAPS
        .with(|m| {
            let mut m = m.borrow_mut();
            m.add(data).or_else(|_| m.add_encoding(data))
        })
        .map_err(js_err)
}

/// Remove every registered CMap.
#[wasm_bindgen(js_name = clearCidMaps)]
pub fn clear_cid_maps() {
    CID_MAPS.with(|m| *m.borrow_mut() = CidMaps::new());
}

/// Register a substitute font (`.ttf`/`.otf`/`.pfb`/`.pfa` bytes) for slot `slot`
/// (`sans`, `serif-bold`, `symbol`, `cjk-japanese`, ...).
#[wasm_bindgen(js_name = registerFont)]
pub fn register_font(slot: &str, data: &[u8]) -> Result<(), JsValue> {
    let slot = FontSlot::from_name(slot).ok_or_else(|| {
        js_err(Error::new(
            ErrorKind::InvalidArgument,
            format!("unknown font slot '{slot}'"),
        ))
    })?;
    FONTS
        .with(|f| f.borrow_mut().add(slot, data))
        .map_err(js_err)
}

/// Add a layer choice for the next render only (D283); object 0, which is
/// never a layer, drops those added. JS has checked them against the
/// layers and applied the radio button groups.
#[wasm_bindgen(js_name = setRenderLayer)]
pub fn set_render_layer(num: u32, generation: u16, shown: bool) {
    LAYERS.with_borrow_mut(|choices| {
        if num == 0 {
            choices.clear();
        } else {
            choices.push((ObjId::new(num, generation), shown));
        }
    });
}

/// Remove every registered substitute font.
#[wasm_bindgen(js_name = clearFonts)]
pub fn clear_fonts() {
    FONTS.with(|f| *f.borrow_mut() = FontSet::new());
}

/// The lossy steps of a save to a target size (#109, D141), as JSON in
/// the JS API's units: `images` options (SSIM 0-1, PSNR in dB, `bilevel`
/// a dpi or false) and `trimVectors`.
#[wasm_bindgen(js_name = targetLadderJson)]
pub fn target_ladder_json() -> String {
    let mut s = String::from("[");
    for (i, st) in quire_pdf::TARGET_LADDER.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let im = &st.images;
        s.push_str(&format!(
            "{{\"images\":{{\"quality\":{},\"maxDpi\":{},\"minQuality\":{},\"minSsim\":{},\"minPalettePsnr\":{},\"bilevel\":{}}},\"trimVectors\":{}}}",
            im.quality,
            im.max_dpi.map_or("null".to_owned(), |v| v.to_string()),
            im.min_quality,
            im.min_ssim.map_or("null".to_owned(), |v| (f64::from(v) / 1000.0).to_string()),
            im.min_palette_psnr.map_or("null".to_owned(), |v| (f64::from(v) / 10.0).to_string()),
            im.bilevel.map_or("false".to_owned(), |v| v.to_string()),
            st.trim_vectors,
        ));
    }
    s.push(']');
    s
}

/// The slots holding a registered font, as a JSON array of names.
#[wasm_bindgen(js_name = fontSlotsJson)]
pub fn font_slots_json() -> String {
    let mut s = String::from("[");
    for (i, slot) in FONTS.with(|f| f.borrow().slots()).into_iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        json_str(&mut s, slot.name());
    }
    s.push(']');
    s
}

/// The format `Pdf.open` reads `bytes` as: `pdf`, `cbz`, `cbt` or `image`.
#[wasm_bindgen(js_name = detectFormat)]
pub fn detect_format(bytes: &[u8]) -> String {
    quire_pdf::formats::detect(bytes).as_str().to_owned()
}

/// An image's `[width, height, format, orientation]`, as drawn (D220);
/// format 0 JPEG, 1 PNG, 2 BMP, 3 GIF, 4 TIFF, 5 WebP (D229).
#[wasm_bindgen(js_name = imageInfo)]
pub fn image_info(bytes: &[u8]) -> Result<Vec<u32>, JsValue> {
    use quire_pdf::ImageFormat as F;
    let i = quire_pdf::image_info_with(bytes, &codecs()).map_err(js_err)?;
    let format = match i.format {
        F::Jpeg => 0,
        F::Png => 1,
        F::Bmp => 2,
        F::Gif => 3,
        F::Tiff => 4,
        F::Webp => 5,
    };
    Ok(vec![i.width, i.height, format, u32::from(i.orientation)])
}

/// Returns true if `bytes` start with a PDF header.
#[wasm_bindgen(js_name = looksLikePdf)]
pub fn looks_like_pdf(bytes: &[u8]) -> bool {
    quire_pdf::looks_like_pdf(bytes)
}

/// A document handle. `inherited` holds warnings of the inputs it was merged
/// from (D17: a merged handle reports its inputs' warnings plus its own).
#[wasm_bindgen]
pub struct RawPdf {
    doc: Rc<Document>,
    inherited: Rc<[Warning]>,
    /// Fonts and glyphs kept between renders of this document (D74).
    render: RefCell<RenderCache>,
    /// The last `renderPage`'s pixels (D159): JS reads them in place, and
    /// the next render draws into the same allocation.
    pixels: RefCell<Vec<u8>>,
}

#[wasm_bindgen]
impl RawPdf {
    /// Open `data`. `limits` holds the eight D14 limits in `Limits` field
    /// order; NaN means "default". `password` is the user or owner password
    /// of an encrypted document. `format` is `auto` (the default), `pdf`,
    /// `cbz`, `cbt` or `image` (#143, D145).
    pub fn open(
        // Owned: wasm-bindgen copies the JS bytes into this Vec once, and
        // the document takes it without another copy.
        data: Vec<u8>,
        strict: bool,
        limits: Option<Vec<f64>>,
        password: Option<String>,
        format: Option<String>,
    ) -> Result<RawPdf, JsValue> {
        let opts = open_options(strict, limits, password)?;
        let doc = open_bytes(data, opts, format.as_deref())?;
        Ok(RawPdf {
            doc: Rc::new(doc),
            inherited: Rc::from(Vec::new()),
            render: RefCell::default(),
            pixels: RefCell::default(),
        })
    }

    /// A document of `len` bytes, none of which has arrived (D292): put
    /// them in with `supply`, read a page after `preparePage` allows it, and
    /// `finishPartial` once every byte is there.
    #[wasm_bindgen(js_name = openPartial)]
    pub fn open_partial(
        len: f64,
        strict: bool,
        limits: Option<Vec<f64>>,
        password: Option<String>,
    ) -> Result<RawPdf, JsValue> {
        let opts = open_options(strict, limits, password)?;
        // Saturates: a length past the address space fails as too large.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let len = len as usize;
        let doc = Document::open_partial(len, opts).map_err(js_err)?;
        Ok(RawPdf {
            doc: Rc::new(doc),
            inherited: Rc::from(Vec::new()),
            render: RefCell::default(),
            pixels: RefCell::default(),
        })
    }

    /// `Document::supply`.
    pub fn supply(&mut self, offset: u32, bytes: &[u8]) -> Result<(), JsValue> {
        self.doc_mut()?
            .supply(offset as usize, bytes)
            .map_err(js_err)
    }

    /// `Document::prepare_page`, as flat `start, end` pairs.
    #[wasm_bindgen(js_name = preparePage)]
    pub fn prepare_page(&mut self, page: u32) -> Result<Vec<u32>, JsValue> {
        let ranges = self.doc_mut()?.prepare_page(page as usize);
        Ok(range_pairs(&ranges.map_err(js_err)?))
    }

    /// `Document::prepare_count`: one number is the count; otherwise `start,
    /// end` pairs to supply first.
    #[wasm_bindgen(js_name = prepareCount)]
    pub fn prepare_count(&mut self) -> Result<Vec<u32>, JsValue> {
        Ok(match self.doc_mut()?.prepare_count().map_err(js_err)? {
            Ok(n) => vec![u32::try_from(n).unwrap_or(u32::MAX)],
            Err(ranges) => range_pairs(&ranges),
        })
    }

    /// `Document::take_missing`, as flat `start, end` pairs.
    #[wasm_bindgen(js_name = takeMissing)]
    pub fn take_missing(&mut self) -> Result<Vec<u32>, JsValue> {
        Ok(range_pairs(&self.doc_mut()?.take_missing()))
    }

    /// Open the bytes of a partial document that has them all, as `open`
    /// does with `format`, without copying them. This handle is then an
    /// ordinary document; if that fails, an empty one.
    #[wasm_bindgen(js_name = finishPartial)]
    pub fn finish_partial(&mut self, format: Option<String>) -> Result<(), JsValue> {
        // Its pixels and fonts are the partial document's.
        self.render = RefCell::default();
        self.pixels = RefCell::default();
        let doc = self.doc_mut()?;
        let partial = std::mem::replace(doc, Document::empty(OpenOptions::default()));
        let (data, opts) = partial.into_partial_bytes().map_err(js_err)?;
        *doc = open_bytes(data, opts, format.as_deref())?;
        Ok(())
    }

    /// One page per image (D27). `data` is every image's bytes back to
    /// back, split by `lengths`. `page_w`/`page_h` NaN = each page the
    /// image's size; otherwise the paper size in points.
    #[wasm_bindgen(js_name = fromImages)]
    #[allow(clippy::too_many_arguments)]
    pub fn from_images(
        data: Vec<u8>,
        lengths: Vec<u32>,
        page_w: f64,
        page_h: f64,
        margin: f64,
        dpi: f64,
        strict: bool,
        limits: Option<Vec<f64>>,
    ) -> Result<RawPdf, JsValue> {
        let mut images = Vec::with_capacity(lengths.len());
        let mut rest = data.as_slice();
        for n in lengths {
            let (img, tail) = rest.split_at_checked(n as usize).ok_or_else(|| {
                js_err(Error::new(
                    ErrorKind::InvalidArgument,
                    "image lengths exceed data",
                ))
            })?;
            images.push(img);
            rest = tail;
        }
        let page = if page_w.is_nan() {
            PageSize::Image
        } else {
            PageSize::Fit {
                width: page_w,
                height: page_h,
            }
        };
        let opts = OpenOptions {
            strict,
            limits: build_limits(limits.as_deref())?,
            codecs: codecs(),
            cid_maps: CID_MAPS.with(|m| m.borrow().clone()),
            ..OpenOptions::default()
        };
        let doc = quire_pdf::images_to_pdf(&images, &ImagesOptions { page, margin, dpi }, opts)
            .map_err(js_err)?;
        Ok(RawPdf {
            doc: Rc::new(doc),
            inherited: Rc::from(Vec::new()),
            render: RefCell::default(),
            pixels: RefCell::default(),
        })
    }

    /// A new document with no pages (#139); add them with
    /// `insertBlankPage`.
    pub fn create() -> RawPdf {
        let opts = OpenOptions {
            cid_maps: CID_MAPS.with(|m| m.borrow().clone()),
            codecs: codecs(),
            ..OpenOptions::default()
        };
        RawPdf {
            doc: Rc::new(quire_pdf::Document::empty(opts)),
            inherited: Rc::from(Vec::new()),
            render: RefCell::default(),
            pixels: RefCell::default(),
        }
    }

    /// Document metadata as a JSON object string (D54); absent fields are
    /// left out.
    #[wasm_bindgen(js_name = metadataJson)]
    pub fn metadata_json(&self) -> Result<String, JsValue> {
        let m = self.doc.metadata().map_err(js_err)?;
        let mut s = String::from("{");
        for (key, v) in [
            ("title", &m.title),
            ("author", &m.author),
            ("subject", &m.subject),
            ("keywords", &m.keywords),
            ("creator", &m.creator),
            ("producer", &m.producer),
            ("creationDate", &m.creation_date),
            ("modDate", &m.mod_date),
        ] {
            if let Some(v) = v {
                if s.len() > 1 {
                    s.push(',');
                }
                json_str(&mut s, key);
                s.push(':');
                json_str(&mut s, v);
            }
        }
        s.push('}');
        Ok(s)
    }

    /// Replace the metadata (D54): each given field is set, each missing
    /// one removed. Dates are ISO 8601.
    #[wasm_bindgen(js_name = setMetadata)]
    #[allow(clippy::too_many_arguments)]
    pub fn set_metadata(
        &mut self,
        title: Option<String>,
        author: Option<String>,
        subject: Option<String>,
        keywords: Option<String>,
        creator: Option<String>,
        producer: Option<String>,
        creation_date: Option<String>,
        mod_date: Option<String>,
    ) -> Result<(), JsValue> {
        let m = quire_pdf::Metadata {
            title,
            author,
            subject,
            keywords,
            creator,
            producer,
            creation_date,
            mod_date,
        };
        self.doc_mut()?.set_metadata(&m).map_err(js_err)
    }

    /// The outline as a JSON array string (D60): each item has `id`,
    /// `title`, `open`, `bold`, `italic`, `children`, optionally `color`,
    /// and one of `page` + `view`, `uri` or `other`.
    #[wasm_bindgen(js_name = outlineJson)]
    pub fn outline_json(&self) -> Result<String, JsValue> {
        let items = self.doc.outline().map_err(js_err)?;
        let mut s = String::new();
        outline_items_json(&mut s, &items);
        Ok(s)
    }

    /// Replace the outline (D60). Items arrive flattened in preorder:
    /// `levels` is each item's depth; `ids` the source object number or
    /// NaN; `flags` bit 0 open, 1 bold, 2 italic, 3 has colour; `colors`
    /// three per item; `kinds` 0 none, 1 page, 2 URI, 3 other; `views`
    /// the view kind (0 XYZ, 1 Fit, 2 FitH, 3 FitV, 4 FitR, 5 FitB,
    /// 6 FitBH, 7 FitBV) with four `nums` per item (NaN is null).
    #[wasm_bindgen(js_name = setOutline)]
    #[allow(clippy::too_many_arguments)]
    pub fn set_outline(
        &mut self,
        titles: Vec<String>,
        levels: Vec<u32>,
        ids: Vec<f64>,
        flags: Vec<u8>,
        colors: Vec<f64>,
        kinds: Vec<u8>,
        pages: Vec<u32>,
        views: Vec<u8>,
        nums: Vec<f64>,
        uris: Vec<String>,
    ) -> Result<(), JsValue> {
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_string()));
        let n = titles.len();
        if [
            levels.len(),
            ids.len(),
            flags.len(),
            kinds.len(),
            pages.len(),
            views.len(),
            uris.len(),
        ]
        .iter()
        .any(|l| *l != n)
            || colors.len() != n * 3
            || nums.len() != n * 4
        {
            return Err(bad("outline arrays differ in length"));
        }
        // Object numbers back to ids (generation from the current outline).
        let mut known = std::collections::BTreeMap::new();
        let mut stack: Vec<&OutlineItem> = Vec::new();
        let current = self.doc.outline().map_err(js_err)?;
        stack.extend(current.iter());
        while let Some(i) = stack.pop() {
            if let Some(id) = i.id {
                known.insert(id.num, id);
            }
            stack.extend(i.children.iter());
        }
        // `path[d]` is the open item at depth d; finished items move into
        // their parent's children (or `tops`).
        let mut tops: Vec<OutlineItem> = Vec::new();
        let mut path: Vec<OutlineItem> = Vec::new();
        fn close(path: &mut Vec<OutlineItem>, tops: &mut Vec<OutlineItem>) {
            if let Some(done) = path.pop() {
                match path.last_mut() {
                    Some(p) => p.children.push(done),
                    None => tops.push(done),
                }
            }
        }
        for (i, title) in titles.into_iter().enumerate() {
            let level = levels[i] as usize;
            if level > path.len() {
                return Err(bad("outline levels skip a level"));
            }
            while path.len() > level {
                close(&mut path, &mut tops);
            }
            let target = match kinds[i] {
                0 => OutlineTarget::None,
                1 => OutlineTarget::Page {
                    page: pages[i] as usize,
                    view: view_of(views[i], nums.get(i * 4..i * 4 + 4).unwrap_or(&[]))?,
                },
                2 => OutlineTarget::Uri(uris[i].clone()),
                3 => OutlineTarget::Other,
                _ => return Err(bad("unknown outline target")),
            };
            let mut item = OutlineItem::new(title, target);
            let f = flags[i];
            item.open = f & 1 != 0;
            item.bold = f & 2 != 0;
            item.italic = f & 4 != 0;
            if f & 8 != 0 {
                item.color = Some([colors[i * 3], colors[i * 3 + 1], colors[i * 3 + 2]]);
            }
            let id = ids[i];
            if !id.is_nan() {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let num = id as u32;
                item.id = Some(
                    known
                        .get(&num)
                        .copied()
                        .unwrap_or(ObjId { num, generation: 0 }),
                );
            }
            path.push(item);
        }
        while !path.is_empty() {
            close(&mut path, &mut tops);
        }
        self.doc_mut()?.set_outline(&tops).map_err(js_err)
    }

    /// The links of page `page` as a JSON array (#130): `{ id?, rect,
    /// … }` with the target fields of `outlineJson`.
    #[wasm_bindgen(js_name = linksJson)]
    pub fn links_json(&self, page: u32) -> Result<String, JsValue> {
        let links = self.doc.links(page as usize).map_err(js_err)?;
        let mut s = String::from("[");
        for (i, l) in links.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push('{');
            if let Some(id) = l.id {
                let _ = write!(s, "\"id\":{},", id.num);
            }
            let [a, b, c, d] = l.rect;
            let _ = write!(s, "\"rect\":[{a},{b},{c},{d}]");
            target_json(&mut s, &l.target);
            s.push('}');
        }
        s.push(']');
        Ok(s)
    }

    /// Add a link (#130) to page `dest` with `view` and `nums` (as in
    /// `setOutline`), or to `uri` when given. Returns its object number.
    #[wasm_bindgen(js_name = addLink)]
    pub fn add_link(
        &mut self,
        page: u32,
        rect: Vec<f64>,
        dest: u32,
        view: u8,
        nums: Vec<f64>,
        uri: Option<String>,
    ) -> Result<u32, JsValue> {
        let [a, b, c, d] = rect[..] else {
            return Err(js_err(Error::new(
                ErrorKind::InvalidArgument,
                "rect is [x0, y0, x1, y1]".to_string(),
            )));
        };
        let target = match uri {
            Some(u) => OutlineTarget::Uri(u),
            None => OutlineTarget::Page {
                page: dest as usize,
                view: view_of(view, &nums)?,
            },
        };
        self.doc_mut()?
            .add_link(page as usize, [a, b, c, d], &target)
            .map(|id| id.num)
            .map_err(js_err)
    }

    /// Delete link `id` (an object number from `linksJson`) from `page`.
    #[wasm_bindgen(js_name = deleteLink)]
    pub fn delete_link(&mut self, page: u32, id: u32) -> Result<(), JsValue> {
        let found = ObjId {
            num: id,
            generation: 0,
        };
        self.doc_mut()?
            .delete_link(page as usize, found)
            .map_err(js_err)
    }

    /// A named destination as `{"page":…,"view":{…}}`, or `undefined`.
    #[wasm_bindgen(js_name = destinationJson)]
    pub fn destination_json(&self, name: &str) -> Option<String> {
        let (page, view) = self.doc.named_destination(name.as_bytes())?;
        // `target_json` writes `,"page":…`: drop its leading comma.
        let mut s = String::new();
        target_json(&mut s, &OutlineTarget::Page { page, view });
        s.replace_range(..1, "{");
        s.push('}');
        Some(s)
    }

    /// Page label ranges as JSON (#131): `[{ page, style?, prefix?,
    /// start }]`.
    #[wasm_bindgen(js_name = pageLabelsJson)]
    pub fn page_labels_json(&self) -> String {
        let mut s = String::from("[");
        for (i, r) in self.doc.page_label_ranges().iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "{{\"page\":{}", r.start);
            if let Some(st) = r.style {
                let _ = write!(s, ",\"style\":\"{}\"", st.name());
            }
            if !r.prefix.is_empty() {
                s.push_str(",\"prefix\":");
                json_str(&mut s, &r.prefix);
            }
            let _ = write!(s, ",\"start\":{}}}", r.first);
        }
        s.push(']');
        s
    }

    /// The label of page `page` (0-based).
    #[wasm_bindgen(js_name = pageLabel)]
    pub fn page_label(&self, page: u32) -> Result<String, JsValue> {
        self.doc.page_label(page as usize).map_err(js_err)
    }

    /// Replace the page labels: per range its first page, style (`D`, `R`,
    /// `r`, `A`, `a`, or empty for none), prefix and first number.
    #[wasm_bindgen(js_name = setPageLabels)]
    pub fn set_page_labels(
        &mut self,
        pages: Vec<u32>,
        styles: Vec<String>,
        prefixes: Vec<String>,
        starts: Vec<u32>,
    ) -> Result<(), JsValue> {
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_string()));
        if styles.len() != pages.len()
            || prefixes.len() != pages.len()
            || starts.len() != pages.len()
        {
            return Err(bad("page label arrays differ in length"));
        }
        let mut ranges = Vec::with_capacity(pages.len());
        for (((page, style), prefix), first) in
            pages.into_iter().zip(styles).zip(prefixes).zip(starts)
        {
            let mut r = PageLabelRange::new(
                page as usize,
                match style.as_str() {
                    "" => None,
                    n => Some(
                        LabelStyle::from_name(n.as_bytes())
                            .ok_or_else(|| bad("unknown page label style"))?,
                    ),
                },
            );
            r.prefix = prefix;
            r.first = first;
            ranges.push(r);
        }
        self.doc_mut()?.set_page_labels(&ranges).map_err(js_err)
    }

    /// Attachments as JSON (#132): `[{ kind, name, fileName, page?, id?,
    /// description?, mime?, size?, created?, modified?, relationship?,
    /// embedded }]`.
    #[wasm_bindgen(js_name = attachmentsJson)]
    pub fn attachments_json(&self) -> Result<String, JsValue> {
        let list = self.doc.attachments().map_err(js_err)?;
        let mut s = String::from("[");
        for (i, a) in list.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"kind\":");
            match &a.source {
                AttachmentSource::Annotation { page, id } => {
                    let _ = write!(s, "\"annotation\",\"page\":{page},\"id\":{}", id.num);
                }
                AttachmentSource::Associated(id) => {
                    let _ = write!(s, "\"associated\",\"id\":{}", id.num);
                }
                _ => s.push_str("\"embedded\""),
            }
            for (k, v) in [
                ("name", Some(&a.name)),
                ("fileName", Some(&a.file_name)),
                ("description", a.description.as_ref()),
                ("mime", a.mime.as_ref()),
                ("created", a.created.as_ref()),
                ("modified", a.modified.as_ref()),
                ("relationship", a.relationship.as_ref()),
            ] {
                if let Some(v) = v {
                    let _ = write!(s, ",\"{k}\":");
                    json_str(&mut s, v);
                }
            }
            if let Some(n) = a.size {
                let _ = write!(s, ",\"size\":{n}");
            }
            let _ = write!(s, ",\"embedded\":{}}}", a.embedded);
        }
        s.push(']');
        Ok(s)
    }

    /// An attachment's bytes: by `name` (an `/EmbeddedFiles` entry), or by
    /// `id` and `page` (an annotation), or by `id` alone (an associated
    /// file; `page` is `u32::MAX`).
    #[wasm_bindgen(js_name = attachmentData)]
    pub fn attachment_data(
        &self,
        name: Option<String>,
        page: u32,
        id: u32,
    ) -> Result<Vec<u8>, JsValue> {
        let id = ObjId {
            num: id,
            generation: 0,
        };
        let source = match name {
            Some(n) => AttachmentSource::Embedded(self.doc.embedded_key(&n).unwrap_or_default()),
            None if page == u32::MAX => AttachmentSource::Associated(id),
            None => AttachmentSource::Annotation {
                page: page as usize,
                id,
            },
        };
        self.doc.attachment_data(&source).map_err(js_err)
    }

    /// Embed `data` as attachment `name` (#132), replacing one of that name.
    #[wasm_bindgen(js_name = addAttachment)]
    pub fn add_attachment(
        &mut self,
        name: &str,
        data: &[u8],
        description: Option<String>,
        mime: Option<String>,
        modified: Option<String>,
        relationship: Option<String>,
    ) -> Result<(), JsValue> {
        let mut o = AttachOptions::default();
        o.description = description;
        o.mime = mime;
        o.modified = modified;
        o.relationship = relationship;
        self.doc_mut()?
            .add_attachment(name, data, &o)
            .map_err(js_err)
    }

    /// Remove the embedded file `name` (#132).
    #[wasm_bindgen(js_name = removeAttachment)]
    pub fn remove_attachment(&mut self, name: &str) -> Result<(), JsValue> {
        self.doc_mut()?.remove_attachment(name).map_err(js_err)
    }

    /// The annotations of page `page` as JSON (#135); see `api.js`.
    #[wasm_bindgen(js_name = annotationsJson)]
    pub fn annotations_json(&self, page: u32) -> Result<String, JsValue> {
        let list = self.doc.annotations(page as usize).map_err(js_err)?;
        let mut s = String::from("[");
        let nums = |s: &mut String, v: &[f64]| {
            s.push('[');
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                let _ = write!(s, "{x}");
            }
            s.push(']');
        };
        for (i, a) in list.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "{{\"id\":{},\"subtype\":", a.id.num);
            json_str(&mut s, &a.subtype);
            s.push_str(",\"rect\":");
            nums(&mut s, &a.rect);
            let _ = write!(s, ",\"flags\":{}", a.flags);
            for (k, v) in [
                ("contents", &a.contents),
                ("author", &a.author),
                ("modified", &a.modified),
                ("created", &a.created),
            ] {
                if let Some(v) = v {
                    let _ = write!(s, ",\"{k}\":");
                    json_str(&mut s, v);
                }
            }
            for (k, v) in [("popup", a.popup), ("replyTo", a.reply_to)] {
                if let Some(v) = v {
                    let _ = write!(s, ",\"{k}\":{}", v.num);
                }
            }
            if let Some(m) = &a.annotation {
                // Flat numbers and per-stroke counts; `api.js` shapes them
                // as `addAnnotation` takes them (JS costs no WASM).
                let mut geom: Vec<f64> = Vec::new();
                let mut lens: Vec<usize> = Vec::new();
                let mut flat = |p: &[(f64, f64)]| geom.extend(p.iter().flat_map(|(x, y)| [*x, *y]));
                let ty = match &m.kind {
                    AnnotKind::Note(p) => {
                        flat(&[*p]);
                        "note"
                    }
                    AnnotKind::Highlight(q)
                    | AnnotKind::Underline(q)
                    | AnnotKind::StrikeOut(q)
                    | AnnotKind::Squiggly(q) => {
                        q.iter().for_each(|q| flat(q));
                        match &m.kind {
                            AnnotKind::Highlight(_) => "highlight",
                            AnnotKind::Underline(_) => "underline",
                            AnnotKind::Squiggly(_) => "squiggly",
                            _ => "strikeout",
                        }
                    }
                    AnnotKind::Ink(paths) => {
                        for p in paths {
                            flat(p);
                            lens.push(p.len());
                        }
                        "ink"
                    }
                    AnnotKind::Square(r) => {
                        flat(&[(r[0], r[1]), (r[2], r[3])]);
                        "square"
                    }
                    AnnotKind::Circle(r) => {
                        flat(&[(r[0], r[1]), (r[2], r[3])]);
                        "circle"
                    }
                    AnnotKind::Line(a, b) => {
                        flat(&[*a, *b]);
                        "line"
                    }
                    AnnotKind::Polygon(p) => {
                        flat(p);
                        "polygon"
                    }
                    AnnotKind::PolyLine(p) => {
                        flat(p);
                        "polyline"
                    }
                    AnnotKind::FreeText { rect, text, size } => {
                        flat(&[(rect[0], rect[1]), (rect[2], rect[3])]);
                        s.push_str(",\"text\":");
                        json_str(&mut s, text);
                        let _ = write!(s, ",\"fontSize\":{size}");
                        "freetext"
                    }
                    AnnotKind::Stamp { rect, name } => {
                        flat(&[(rect[0], rect[1]), (rect[2], rect[3])]);
                        s.push_str(",\"name\":");
                        json_str(&mut s, name);
                        "stamp"
                    }
                    AnnotKind::Caret { rect, paragraph } => {
                        flat(&[(rect[0], rect[1]), (rect[2], rect[3])]);
                        let _ = write!(s, ",\"paragraph\":{paragraph}");
                        "caret"
                    }
                    // Not read back as drawn types.
                    _ => "",
                };
                let _ = write!(s, ",\"type\":\"{ty}\",\"geom\":");
                nums(&mut s, &geom);
                if m.line_ends.iter().any(|e| *e != quire_pdf::LineEnd::None) {
                    let _ = write!(
                        s,
                        ",\"ends\":[{},{}]",
                        m.line_ends[0] as u8, m.line_ends[1] as u8
                    );
                }
                if !m.callout.is_empty() {
                    s.push_str(",\"callout\":");
                    let c: Vec<f64> = m.callout.iter().flat_map(|(x, y)| [*x, *y]).collect();
                    nums(&mut s, &c);
                }
                if m.cloud > 0 {
                    let _ = write!(s, ",\"cloud\":{}", m.cloud);
                }
                if !m.dash.is_empty() {
                    s.push_str(",\"dash\":");
                    nums(&mut s, &m.dash);
                }
                if !lens.is_empty() {
                    let l: Vec<f64> = lens.iter().map(|n| *n as f64).collect();
                    s.push_str(",\"lens\":");
                    nums(&mut s, &l);
                }
                s.push_str(",\"color\":");
                nums(&mut s, &m.color);
                if let Some(f) = m.fill {
                    s.push_str(",\"fill\":");
                    nums(&mut s, &f);
                }
                let _ = write!(s, ",\"opacity\":{},\"width\":{}", m.opacity, m.width);
            }
            s.push('}');
        }
        s.push(']');
        Ok(s)
    }

    /// Set an annotation's `/Contents`, `/T` and `/M` (#135); `undefined`
    /// keeps a field, an empty string removes it.
    #[wasm_bindgen(js_name = setAnnotationText)]
    pub fn set_annotation_text(
        &mut self,
        page: u32,
        id: u32,
        contents: Option<String>,
        author: Option<String>,
        modified: Option<String>,
    ) -> Result<(), JsValue> {
        let id = ObjId {
            num: id,
            generation: 0,
        };
        self.doc_mut()?
            .set_annotation_text(
                page as usize,
                id,
                contents.as_deref(),
                author.as_deref(),
                modified.as_deref(),
            )
            .map_err(js_err)
    }

    /// Delete an annotation with its popup and replies (#135).
    #[wasm_bindgen(js_name = deleteAnnotation)]
    pub fn delete_annotation(&mut self, page: u32, id: u32) -> Result<(), JsValue> {
        let id = ObjId {
            num: id,
            generation: 0,
        };
        self.doc_mut()?
            .delete_annotation(page as usize, id)
            .map_err(js_err)
    }

    /// Record edits for undo (D297), keeping `max_steps` steps; 0 is off.
    #[wasm_bindgen(js_name = enableUndo)]
    pub fn enable_undo(&mut self, max_steps: u32) -> Result<(), JsValue> {
        let doc = self.doc_mut()?;
        doc.enable_undo(max_steps as usize).map_err(js_err)
    }

    /// Undo the last step or, with `redo`, redo the step last undone.
    pub fn undo(&mut self, redo: bool) -> Result<bool, JsValue> {
        let doc = self.doc_mut()?;
        if redo { doc.redo() } else { doc.undo() }.map_err(js_err)
    }

    /// The numbers of steps to undo and to redo.
    #[wasm_bindgen(js_name = undoSteps)]
    pub fn undo_steps(&self) -> Vec<u32> {
        let n = |steps: usize| u32::try_from(steps).unwrap_or(u32::MAX);
        vec![n(self.doc.undo_steps()), n(self.doc.redo_steps())]
    }

    /// Begin a group of edits (`keep` absent), or end it, keeping it as one
    /// step or reverting it.
    #[wasm_bindgen(js_name = editGroup)]
    pub fn edit_group(&mut self, keep: Option<bool>) -> Result<(), JsValue> {
        let doc = self.doc_mut()?;
        match keep {
            None => doc.begin_edit(),
            Some(keep) => doc.end_edit(keep),
        }
        .map_err(js_err)
    }

    /// Form fields as a JSON array string (D28).
    #[wasm_bindgen(js_name = fieldsJson)]
    pub fn fields_json(&self) -> Result<String, JsValue> {
        let fields = self.doc.fields().map_err(js_err)?;
        let list = |s: &mut String, v: &[String]| {
            s.push('[');
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                json_str(s, x);
            }
            s.push(']');
        };
        let mut s = String::from("[");
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"name\":");
            json_str(&mut s, &f.name);
            s.push_str(",\"kind\":");
            json_str(&mut s, f.kind.as_str());
            s.push_str(",\"value\":");
            list(&mut s, &f.value);
            s.push_str(",\"options\":");
            list(&mut s, &f.options);
            let _ = write!(
                s,
                ",\"readOnly\":{},\"required\":{}",
                f.read_only, f.required
            );
            if let Some(m) = f.max_len {
                let _ = write!(s, ",\"maxLen\":{m}");
            }
            s.push('}');
        }
        s.push(']');
        Ok(s)
    }

    /// Set a field: `text` for text, `checked` for a boolean, `choices`
    /// for a list (exactly one is given).
    #[wasm_bindgen(js_name = setField)]
    pub fn set_field(
        &mut self,
        name: String,
        text: Option<String>,
        checked: Option<bool>,
        choices: Option<Vec<String>>,
    ) -> Result<(), JsValue> {
        let value = match (text, checked, choices) {
            (Some(t), None, None) => FieldValue::Text(t),
            (None, Some(c), None) => FieldValue::Checked(c),
            (None, None, Some(c)) => FieldValue::Choice(c),
            _ => {
                return Err(js_err(Error::new(
                    ErrorKind::InvalidArgument,
                    "one field value expected",
                )));
            }
        };
        self.doc_mut()?.set_field(&name, value).map_err(js_err)
    }

    /// Add a form field (#137). `kind` is "text", "checkbox", "radio",
    /// "combo", "list", "button" or "signature"; `rects` is one displayed
    /// rect, or one per option for a radio group. `colors` is the text
    /// colour then the border and background colours, each three numbers
    /// or NaN for none. `flags`: 1 read-only, 2 required, 4 multiline,
    /// 8 password, 16 comb, 32 checked, 64 editable, 128 multi-select.
    /// `value` is the text, combo value, selected radio option or button
    /// caption; `options` the choices or radio option names; `selected`
    /// the selected list options.
    #[wasm_bindgen(js_name = addField)]
    #[allow(clippy::too_many_arguments)]
    pub fn add_field(
        &mut self,
        page: u32,
        kind: String,
        name: String,
        rects: Vec<f64>,
        font_size: f64,
        border_width: f64,
        colors: Vec<f64>,
        align: String,
        flags: u32,
        max_len: Option<u32>,
        value: Option<String>,
        options: Vec<String>,
        selected: Vec<String>,
        tooltip: Option<String>,
    ) -> Result<(), JsValue> {
        use quire_pdf::{NewField, NewFieldKind, TextAlign};
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_owned()));
        if rects.is_empty() || !rects.len().is_multiple_of(4) {
            return Err(bad("rects take 4 numbers each"));
        }
        let rects: Vec<Rect> = rects
            .as_chunks::<4>()
            .0
            .iter()
            .map(|[a, b, c, d]| Rect::new(*a, *b, *c, *d))
            .collect();
        let color = |i: usize| -> Option<[f64; 3]> {
            let v = colors.get(i..i.checked_add(3)?)?;
            if v.iter().any(|x| x.is_nan()) {
                None
            } else {
                Some([v[0], v[1], v[2]])
            }
        };
        if colors.len() != 9 {
            return Err(bad("colors take 9 numbers"));
        }
        let flag = |b: u32| flags & b != 0;
        let fk = match kind.as_str() {
            "text" => NewFieldKind::Text {
                value: value.unwrap_or_default(),
                multiline: flag(4),
                password: flag(8),
                max_len,
                comb: flag(16),
            },
            "checkbox" => NewFieldKind::Checkbox { checked: flag(32) },
            "radio" => {
                if options.len() != rects.len() {
                    return Err(bad("a radio group takes one rect per option"));
                }
                NewFieldKind::Radio {
                    options: options.into_iter().zip(rects.iter().copied()).collect(),
                    selected: value,
                }
            }
            "combo" => NewFieldKind::ComboBox {
                options,
                value,
                editable: flag(64),
            },
            "list" => NewFieldKind::ListBox {
                options,
                selected,
                multi: flag(128),
            },
            "button" => NewFieldKind::PushButton {
                caption: value.unwrap_or_default(),
            },
            "signature" => NewFieldKind::Signature,
            _ => return Err(bad("unknown field type")),
        };
        let align = match align.as_str() {
            "left" => TextAlign::Left,
            "center" => TextAlign::Center,
            "right" => TextAlign::Right,
            _ => return Err(bad(r#"align is "left", "center" or "right""#)),
        };
        let mut f = NewField::new(
            &name,
            fk,
            rects
                .first()
                .copied()
                .ok_or_else(|| bad("rects is empty"))?,
        );
        f.font_size = font_size;
        f.border_width = border_width;
        f.color = color(0).ok_or_else(|| bad("color is [r, g, b]"))?;
        f.border_color = color(3);
        f.background = color(6);
        f.align = align;
        f.read_only = flag(1);
        f.required = flag(2);
        f.tooltip = tooltip;
        let page = usize::try_from(page).map_err(|_| bad("page out of range"))?;
        self.doc_mut()?.add_field(page, &f).map_err(js_err)?;
        Ok(())
    }

    /// Reset the named fields (all when absent) to their defaults; returns
    /// how many were reset.
    #[wasm_bindgen(js_name = resetFields)]
    pub fn reset_fields(&mut self, names: Option<Vec<String>>) -> Result<u32, JsValue> {
        let n = self
            .doc_mut()?
            .reset_fields(names.as_deref())
            .map_err(js_err)?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// The form's calculation order (`/CO`), as field names.
    #[wasm_bindgen(js_name = calculationOrder)]
    pub fn calculation_order(&self) -> Result<Vec<String>, JsValue> {
        self.doc.calculation_order().map_err(js_err)
    }

    /// Flatten form fields (D31): the named fields, or every widget when
    /// `names` is absent. `annots` picks other annotations (D61): 0 none,
    /// 1 all, 2 those whose subtype is in `subtypes`. Returns
    /// `{"drawn":n,"removed":n,"annotations":{"drawn":n,"removed":n}}`.
    pub fn flatten(
        &mut self,
        names: Option<Vec<String>>,
        annots: u8,
        subtypes: Vec<String>,
    ) -> Result<String, JsValue> {
        let doc = self.doc_mut()?;
        let mut opts = FlattenOptions::default();
        opts.fields = names;
        opts.annotations = match annots {
            0 => AnnotFlatten::None,
            1 => AnnotFlatten::All,
            _ => AnnotFlatten::Subtypes(subtypes),
        };
        let r = doc.flatten_with(&opts).map_err(js_err)?;
        Ok(format!(
            "{{\"drawn\":{},\"removed\":{},\"annotations\":{{\"drawn\":{},\"removed\":{}}}}}",
            r.fields.drawn, r.fields.removed, r.annotations.drawn, r.annotations.removed
        ))
    }

    /// Redact page `page` (0-based) under `rects` (flat `x0 y0 x1 y1`
    /// quadruples in displayed-page coordinates, D52). `fill` is the box
    /// colour `[r, g, b]`, or empty for no boxes. Returns the report as
    /// JSON.
    pub fn redact(
        &mut self,
        page: u32,
        rects: Vec<f64>,
        fill: Vec<f64>,
    ) -> Result<String, JsValue> {
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_owned()));
        if !rects.len().is_multiple_of(4) {
            return Err(bad("rects take 4 numbers each"));
        }
        let rects: Vec<quire_pdf::Rect> = rects
            .as_chunks::<4>()
            .0
            .iter()
            .map(|[a, b, c, d]| quire_pdf::Rect::new(*a, *b, *c, *d))
            .collect();
        let fill = match fill.as_slice() {
            [] => None,
            [r, g, b] => Some([*r, *g, *b]),
            _ => return Err(bad("fill is [r, g, b]")),
        };
        let page = usize::try_from(page).map_err(|_| bad("page out of range"))?;
        let r = self
            .doc_mut()?
            .redact_with(page, &rects, &quire_pdf::RedactOptions { fill })
            .map_err(js_err)?;
        Ok(format!(
            "{{\"text\":{{\"glyphs\":{},\"markedContent\":{}}},\"images\":{{\"painted\":{},\"removed\":{}}},\
             \"lineArt\":{{\"paths\":{},\"shadings\":{}}},\"forms\":{{\"copied\":{},\"removed\":{}}},\
             \"annotations\":{},\"fields\":{},\"unreadable\":{},\"keptUnreadable\":{}}}",
            r.text.glyphs,
            r.text.marked_content,
            r.images.painted,
            r.images.removed,
            r.line_art.paths,
            r.line_art.shadings,
            r.forms_copied,
            r.forms_removed,
            r.annotations,
            r.fields,
            r.unreadable,
            r.kept_unreadable
        ))
    }

    /// Place a JPEG or PNG image on page `page` (0-based) in `rect`
    /// (`x0 y0 x1 y1`, displayed-page coordinates, D53). `fit` is
    /// `"contain"` or `"fill"`, `mode` `"content"` or `"annotation"`.
    #[wasm_bindgen(js_name = placeImage)]
    pub fn place_image(
        &mut self,
        page: u32,
        image: &[u8],
        rect: Vec<f64>,
        fit: String,
        mode: String,
        opacity: f64,
    ) -> Result<(), JsValue> {
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_owned()));
        let [x0, y0, x1, y1] = rect.as_slice() else {
            return Err(bad("rect is [x0, y0, x1, y1]"));
        };
        let fit = match fit.as_str() {
            "contain" => quire_pdf::ImageFit::Contain,
            "fill" => quire_pdf::ImageFit::Fill,
            _ => return Err(bad("fit is \"contain\" or \"fill\"")),
        };
        let mode = match mode.as_str() {
            "content" => quire_pdf::StampMode::Content,
            "annotation" => quire_pdf::StampMode::Annotation,
            _ => return Err(bad("mode is \"content\" or \"annotation\"")),
        };
        let page = usize::try_from(page).map_err(|_| bad("page out of range"))?;
        let opts = quire_pdf::ImageStamp { fit, mode, opacity };
        self.doc_mut()?
            .place_image(page, image, quire_pdf::Rect::new(*x0, *y0, *x1, *y1), &opts)
            .map_err(js_err)?;
        Ok(())
    }

    /// Embed TrueType or OpenType font `data` (collection member `index`) for
    /// `drawText` (#138); returns its handle.
    #[wasm_bindgen(js_name = addFont)]
    pub fn add_font(&mut self, data: &[u8], index: u32) -> Result<u32, JsValue> {
        Ok(self.doc_mut()?.add_font(data, index).map_err(js_err)?.0)
    }

    /// Write `text` on page `page` (0-based) in `rect` (displayed-page
    /// coordinates), wrapped (#138). `font` is a handle from `addFont`, or
    /// `None` for the standard font `standard`. `align` is `"left"`,
    /// `"center"` or `"right"`. Returns `{"lines","fits","missing"}`.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = drawText)]
    pub fn draw_text(
        &mut self,
        page: u32,
        text: &str,
        rect: Vec<f64>,
        font: Option<u32>,
        standard: String,
        size: f64,
        color: Vec<f64>,
        align: String,
        line_height: f64,
        opacity: f64,
    ) -> Result<String, JsValue> {
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_owned()));
        let [x0, y0, x1, y1] = rect.as_slice() else {
            return Err(bad("rect is [x0, y0, x1, y1]"));
        };
        let [r, g, b] = color.as_slice() else {
            return Err(bad("color is [r, g, b]"));
        };
        let align = match align.as_str() {
            "left" => quire_pdf::TextAlign::Left,
            "center" => quire_pdf::TextAlign::Center,
            "right" => quire_pdf::TextAlign::Right,
            _ => return Err(bad("align is \"left\", \"center\" or \"right\"")),
        };
        let opts = quire_pdf::DrawTextOptions {
            font: match font {
                Some(id) => quire_pdf::DrawFont::Embedded(quire_pdf::FontId(id)),
                None => quire_pdf::DrawFont::Standard(standard),
            },
            size,
            color: [*r, *g, *b],
            align,
            line_height,
            opacity,
        };
        let page = usize::try_from(page).map_err(|_| bad("page out of range"))?;
        let l = self
            .doc_mut()?
            .draw_text(page, text, Rect::new(*x0, *y0, *x1, *y1), &opts)
            .map_err(js_err)?;
        Ok(format!(
            "{{\"lines\":{},\"fits\":{},\"missing\":{}}}",
            l.lines, l.fits, l.missing
        ))
    }

    /// Draw on page `page` (0-based) (#139). The drawing comes encoded by
    /// `api.js`'s `Drawing`: one opcode per command in `codes`, its numbers
    /// in order in `nums`, its strings in `strs` and image bytes in `blob`.
    /// `mode` is `"append"`, `"behind"` or `"replace"`. Returns
    /// `{"missing"}`.
    pub fn draw(
        &mut self,
        page: u32,
        codes: &[u8],
        nums: Vec<f64>,
        strs: Vec<String>,
        blob: &[u8],
        mode: String,
    ) -> Result<String, JsValue> {
        use quire_pdf::{Color, DrawFont, FillRule, ImageFit};
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_owned()));
        let mut n = nums.into_iter();
        let mut s = strs.into_iter();
        let mut num = || n.next().ok_or_else(|| bad("drawing is truncated"));
        let mut text = || s.next().ok_or_else(|| bad("drawing is truncated"));
        let mut at = 0usize;
        let mut d = quire_pdf::Drawing::new();
        let rule = |v: f64| {
            if v == 1.0 {
                FillRule::EvenOdd
            } else {
                FillRule::NonZero
            }
        };
        for &c in codes {
            match c {
                1 => d.move_to(num()?, num()?),
                2 => d.line_to(num()?, num()?),
                3 => d.curve_to(num()?, num()?, num()?, num()?, num()?, num()?),
                4 => d.close(),
                5 => d.rect(num()?, num()?, num()?, num()?),
                6 => d.fill(rule(num()?)),
                7 => d.stroke(),
                8 => d.fill_stroke(rule(num()?)),
                9 => d.clip(rule(num()?)),
                10 => d.save(),
                11 => d.restore(),
                12 => d.transform([num()?, num()?, num()?, num()?, num()?, num()?]),
                13 | 14 => {
                    let col = match num()? as u8 {
                        1 => Color::Gray(num()?),
                        3 => Color::Rgb(num()?, num()?, num()?),
                        4 => Color::Cmyk(num()?, num()?, num()?, num()?),
                        _ => return Err(bad("a colour has 1, 3 or 4 components")),
                    };
                    if c == 13 {
                        d.fill_color(col)
                    } else {
                        d.stroke_color(col)
                    }
                }
                15 => d.line_width(num()?),
                16 => d.line_cap(num()? as u8),
                17 => d.line_join(num()? as u8),
                18 => d.miter_limit(num()?),
                19 => {
                    let k = num()? as usize;
                    let mut v = Vec::new();
                    for _ in 0..k {
                        v.push(num()?);
                    }
                    d.dash(&v, num()?)
                }
                20 => d.opacity(num()?, num()?),
                21 => d.blend_mode(&text()?),
                22 => {
                    let len = num()? as usize;
                    let end = at.saturating_add(len);
                    let img = blob
                        .get(at..end)
                        .ok_or_else(|| bad("drawing is truncated"))?;
                    at = end;
                    let r = Rect::new(num()?, num()?, num()?, num()?);
                    let fit = if num()? == 1.0 {
                        ImageFit::Fill
                    } else {
                        ImageFit::Contain
                    };
                    d.image(img, r, fit)
                }
                23 | 24 => {
                    let (x, y, size, id) = (num()?, num()?, num()?, num()?);
                    // 24 is hidden text, with the width to stretch it to.
                    let width = if c == 24 { Some(num()?) } else { None };
                    let t = text()?;
                    let font = if id < 0.0 {
                        DrawFont::Standard(text()?)
                    } else {
                        DrawFont::Embedded(quire_pdf::FontId(id as u32))
                    };
                    match width {
                        Some(w) => d.hidden_text(x, y, &t, font, size, w),
                        None => d.text(x, y, &t, font, size),
                    }
                }
                _ => return Err(bad("unknown drawing command")),
            };
        }
        let mode = match mode.as_str() {
            "append" => quire_pdf::DrawMode::Append,
            "behind" => quire_pdf::DrawMode::Behind,
            "replace" => quire_pdf::DrawMode::Replace,
            _ => return Err(bad("mode is \"append\", \"behind\" or \"replace\"")),
        };
        let page = usize::try_from(page).map_err(|_| bad("page out of range"))?;
        let r = self.doc_mut()?.draw(page, &d, mode).map_err(js_err)?;
        Ok(format!("{{\"missing\":{}}}", r.missing))
    }

    /// Add an annotation (D32), or with `update` (an object number) replace
    /// that annotation (#135), and return its object number (0 when drawn
    /// into the content). `geom` holds the kind's numbers flat (see
    /// `api.js`); `lens` the point count of each ink stroke. D186's kinds
    /// take `parent` (the annotation a pop-up or reply belongs to), `data`
    /// (an image or a file), `label` (a stamp's name, an attachment's
    /// icon), `mime`, `flag` (open, group, paragraph, stretch), `ends`
    /// (line ending indexes), `cloud`, `callout` (flat points) and `dash`
    /// (border dash lengths).
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = addAnnotation)]
    pub fn add_annotation(
        &mut self,
        page: u32,
        kind: String,
        geom: Vec<f64>,
        lens: Vec<u32>,
        color: Vec<f64>,
        fill: Option<Vec<f64>>,
        opacity: f64,
        width: f64,
        author: Option<String>,
        contents: Option<String>,
        modified: Option<String>,
        text: Option<String>,
        size: f64,
        content: bool,
        update: u32,
        parent: u32,
        data: Vec<u8>,
        label: Option<String>,
        mime: Option<String>,
        flag: bool,
        ends: Vec<u8>,
        cloud: u8,
        callout: Vec<f64>,
        dash: Vec<f64>,
    ) -> Result<u32, JsValue> {
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_owned()));
        let link = ObjId {
            num: parent,
            generation: 0,
        };
        let pts = |g: &[f64]| -> Vec<(f64, f64)> {
            g.as_chunks::<2>().0.iter().map(|[x, y]| (*x, *y)).collect()
        };
        let four = |g: &[f64]| -> Result<[f64; 4], JsValue> {
            match g {
                [a, b, c, d] => Ok([*a, *b, *c, *d]),
                _ => Err(bad("expected 4 numbers")),
            }
        };
        let quads = |g: &[f64]| -> Result<Vec<[(f64, f64); 4]>, JsValue> {
            if !g.len().is_multiple_of(8) {
                return Err(bad("quads take 8 numbers each"));
            }
            Ok(pts(g).as_chunks::<4>().0.to_vec())
        };
        let k = match kind.as_str() {
            "note" => match geom.as_slice() {
                [x, y] => AnnotKind::Note((*x, *y)),
                _ => return Err(bad("note takes [x, y]")),
            },
            "highlight" => AnnotKind::Highlight(quads(&geom)?),
            "underline" => AnnotKind::Underline(quads(&geom)?),
            "strikeout" => AnnotKind::StrikeOut(quads(&geom)?),
            "squiggly" => AnnotKind::Squiggly(quads(&geom)?),
            "ink" => {
                let all = pts(&geom);
                let mut strokes = Vec::new();
                let mut at = 0usize;
                for n in lens {
                    let end = at.saturating_add(n as usize);
                    strokes.push(
                        all.get(at..end)
                            .ok_or_else(|| bad("bad ink paths"))?
                            .to_vec(),
                    );
                    at = end;
                }
                AnnotKind::Ink(strokes)
            }
            "square" => AnnotKind::Square(four(&geom)?),
            "circle" => AnnotKind::Circle(four(&geom)?),
            "line" => match geom.as_slice() {
                [a, b, c, d] => AnnotKind::Line((*a, *b), (*c, *d)),
                _ => return Err(bad("line takes from and to")),
            },
            "polygon" => AnnotKind::Polygon(pts(&geom)),
            "polyline" => AnnotKind::PolyLine(pts(&geom)),
            "freetext" => AnnotKind::FreeText {
                rect: four(&geom)?,
                text: text.unwrap_or_default(),
                size,
            },
            "stamp" => AnnotKind::Stamp {
                rect: four(&geom)?,
                name: label.unwrap_or_default(),
            },
            "image" => AnnotKind::ImageStamp {
                rect: four(&geom)?,
                image: data,
                fit: if flag {
                    quire_pdf::ImageFit::Fill
                } else {
                    quire_pdf::ImageFit::Contain
                },
            },
            "caret" => AnnotKind::Caret {
                rect: four(&geom)?,
                paragraph: flag,
            },
            "popup" => AnnotKind::Popup {
                parent: link,
                rect: four(&geom)?,
                open: flag,
            },
            "reply" => AnnotKind::Reply {
                to: link,
                group: flag,
            },
            "attachment" => match geom.as_slice() {
                [x, y] => AnnotKind::FileAttachment {
                    at: (*x, *y),
                    file_name: text.unwrap_or_default(),
                    data,
                    icon: label.unwrap_or_default(),
                    mime,
                },
                _ => return Err(bad("attachment takes [x, y]")),
            },
            _ => return Err(bad("unknown annotation type")),
        };
        let rgb = |c: &[f64]| -> Result<[f64; 3], JsValue> {
            match c {
                [r, g, b] => Ok([*r, *g, *b]),
                _ => Err(bad("colours are [r, g, b]")),
            }
        };
        let mut a = Annotation::new(k);
        if !color.is_empty() {
            a.color = rgb(&color)?;
        }
        a.fill = fill.as_deref().map(rgb).transpose()?;
        a.opacity = opacity;
        a.width = width;
        a.author = author;
        a.contents = contents;
        a.modified = modified;
        for (e, i) in a.line_ends.iter_mut().zip(&ends) {
            *e = quire_pdf::LineEnd::from_index(usize::from(*i))
                .ok_or_else(|| bad("unknown line ending"))?;
        }
        a.cloud = cloud;
        a.callout = pts(&callout);
        a.dash = dash;
        let doc = self.doc_mut()?;
        if update != 0 {
            let id = ObjId {
                num: update,
                generation: 0,
            };
            doc.update_annotation(page as usize, id, &a)
                .map(|()| update)
                .map_err(js_err)
        } else if content {
            doc.draw_annotation(page as usize, &a)
                .map(|()| 0)
                .map_err(js_err)
        } else {
            doc.add_annotation(page as usize, &a)
                .map(|id| id.num)
                .map_err(js_err)
        }
    }

    /// Step 1 of signing (D38). `chain` holds the intermediate
    /// certificates back to back, `chain_lens` their lengths. `rect` is
    /// empty for an invisible signature. `contents_size` 0 means "estimate".
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = prepareSignature)]
    pub fn prepare_signature(
        &mut self,
        field: Option<String>,
        new_field_name: Option<String>,
        page: u32,
        rect: Vec<f64>,
        certificate: Vec<u8>,
        chain: Vec<u8>,
        chain_lens: Vec<u32>,
        digest: String,
        time: Option<String>,
        name: Option<String>,
        reason: Option<String>,
        location: Option<String>,
        contact_info: Option<String>,
        contents_size: u32,
        timestamp: bool,
    ) -> Result<RawSignature, JsValue> {
        let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_owned()));
        let digest = match digest.as_str() {
            "SHA-256" => DigestAlgorithm::Sha256,
            "SHA-384" => DigestAlgorithm::Sha384,
            "SHA-512" => DigestAlgorithm::Sha512,
            _ => return Err(bad("digest must be SHA-256, SHA-384 or SHA-512")),
        };
        let rect = match rect.as_slice() {
            [] => None,
            [a, b, c, d] => Some([*a, *b, *c, *d]),
            _ => return Err(bad("rect takes 4 numbers")),
        };
        let mut certs = Vec::new();
        let mut at = 0usize;
        for n in chain_lens {
            let end = at.saturating_add(n as usize);
            certs.push(chain.get(at..end).ok_or_else(|| bad("bad chain"))?.to_vec());
            at = end;
        }
        let opts = SignOptions {
            field,
            new_field_name,
            page: page as usize,
            rect,
            certificate,
            chain: certs,
            digest,
            time,
            name,
            reason,
            location,
            contact_info,
            contents_size: (contents_size > 0).then_some(contents_size as usize),
            timestamp,
        };
        let doc = Rc::get_mut(&mut self.doc).ok_or_else(|| {
            js_err(Error::new(
                ErrorKind::InvalidArgument,
                "this Pdf is in use by a pending merge or saveAsync",
            ))
        })?;
        let p = doc.prepare_signature(&opts).map_err(js_err)?;
        Ok(RawSignature { inner: Some(p) })
    }

    /// Rotate the selected pages (1-based `spec` or `list`, see
    /// [`selection`]) clockwise by `degrees`, a multiple of 90 (D42).
    pub fn rotate(
        &mut self,
        spec: Option<String>,
        list: Option<Vec<u32>>,
        degrees: i32,
    ) -> Result<(), JsValue> {
        let pages = selection(&self.doc, spec, list)?.ok_or_else(no_pages)?;
        self.doc_mut()?
            .rotate_pages(&pages, i64::from(degrees))
            .map_err(js_err)
    }

    /// Delete the selected pages (1-based `spec` or `list`) (D42).
    #[wasm_bindgen(js_name = deletePages)]
    pub fn delete_pages(
        &mut self,
        spec: Option<String>,
        list: Option<Vec<u32>>,
    ) -> Result<(), JsValue> {
        let pages = selection(&self.doc, spec, list)?.ok_or_else(no_pages)?;
        self.doc_mut()?.delete_pages(&pages).map_err(js_err)
    }

    /// Set box `kind` (0 media, 1 crop, 2 bleed, 3 trim, 4 art) of the
    /// selected pages (1-based `spec` or `list`) to `rect` (4 numbers,
    /// default user space), or remove it when `rect` is absent (D121).
    #[wasm_bindgen(js_name = setPageBox)]
    pub fn set_page_box(
        &mut self,
        spec: Option<String>,
        list: Option<Vec<u32>>,
        kind: u8,
        rect: Option<Vec<f64>>,
    ) -> Result<(), JsValue> {
        let pages = selection(&self.doc, spec, list)?.ok_or_else(no_pages)?;
        let kind = match kind {
            0 => PageBox::Media,
            1 => PageBox::Crop,
            2 => PageBox::Bleed,
            3 => PageBox::Trim,
            _ => PageBox::Art,
        };
        let rect = match rect.as_deref() {
            None => None,
            Some([a, b, c, d]) => Some(Rect::new(*a, *b, *c, *d)),
            Some(_) => {
                return Err(js_err(Error::new(
                    ErrorKind::InvalidArgument,
                    "a box is 4 numbers",
                )));
            }
        };
        self.doc_mut()?
            .set_page_box(&pages, kind, rect)
            .map_err(js_err)
    }

    /// Resize the selected pages (1-based `spec` or `list`) with their
    /// content (D121): by `scale` when it is positive, else to `width` ×
    /// `height` points as shown.
    #[wasm_bindgen(js_name = resizePages)]
    pub fn resize_pages(
        &mut self,
        spec: Option<String>,
        list: Option<Vec<u32>>,
        width: f64,
        height: f64,
        scale: f64,
    ) -> Result<(), JsValue> {
        let pages = selection(&self.doc, spec, list)?.ok_or_else(no_pages)?;
        let size = if scale > 0.0 {
            Resize::Scale(scale)
        } else {
            Resize::To(width, height)
        };
        self.doc_mut()?.resize_pages(&pages, size).map_err(js_err)
    }

    /// Impose the selected pages of `src` (1-based `spec` or `list`, all
    /// when neither) onto `cols` × `rows` sheets, `width` × `height` points
    /// or fitted to the first page (D121). Returns a new document.
    #[allow(clippy::too_many_arguments)]
    pub fn impose(
        src: &RawPdf,
        spec: Option<String>,
        list: Option<Vec<u32>>,
        cols: u32,
        rows: u32,
        width: Option<f64>,
        height: Option<f64>,
        margin: f64,
        gap: f64,
    ) -> Result<RawPdf, JsValue> {
        let pages = selection(&src.doc, spec, list)?;
        let opts = ImposeOptions {
            cols,
            rows,
            sheet: width.zip(height),
            margin,
            gap,
        };
        let out = quire_pdf::impose(&src.doc, pages.as_deref(), &opts).map_err(js_err)?;
        let mut inherited: Vec<Warning> = src.inherited.iter().cloned().collect();
        inherited.extend(src.doc.warnings());
        Ok(RawPdf {
            doc: Rc::new(out),
            inherited: Rc::from(inherited),
            render: RefCell::default(),
            pixels: RefCell::default(),
        })
    }

    /// The selected pages (1-based `spec` or `list`, all when neither)
    /// drawn into a new document as plain drawing commands (#139, D152).
    /// `raster_dpi` is the resolution of shadings and soft masks.
    #[wasm_bindgen(js_name = pagesToPdf)]
    pub fn pages_to_pdf(
        src: &RawPdf,
        spec: Option<String>,
        list: Option<Vec<u32>>,
        annotations: bool,
        raster_dpi: f64,
    ) -> Result<RawPdf, JsValue> {
        let pages = match selection(&src.doc, spec, list)? {
            Some(p) => p,
            None => (0..src.doc.page_tree().map_err(js_err)?.pages.len()).collect(),
        };
        let out = src
            .doc
            .pages_to_pdf(&pages, &vector_options(annotations, raster_dpi))
            .map_err(js_err)?;
        Ok(RawPdf {
            doc: Rc::new(out),
            inherited: Rc::from(Vec::new()),
            render: RefCell::default(),
            pixels: RefCell::default(),
        })
    }

    /// Page `page` (0-based) as an SVG document (#144, D152), within
    /// `max_bytes` for each image and for the document (D271).
    #[wasm_bindgen(js_name = renderPageSvg)]
    pub fn render_page_svg(
        &self,
        page: u32,
        annotations: bool,
        raster_dpi: f64,
        max_bytes: usize,
        selectable_text: bool,
    ) -> Result<String, JsValue> {
        let mut opts = vector_options(annotations, raster_dpi);
        opts.max_bytes = max_bytes;
        opts.selectable_text = selectable_text;
        self.doc
            .render_page_svg(page as usize, &opts)
            .map_err(js_err)
    }

    /// Insert a blank page so it becomes page index `at` (0-based,
    /// `0..=count`) (D119). Without `width` and `height`, it takes the
    /// displayed size of the page it goes before (the last when appending).
    #[wasm_bindgen(js_name = insertBlankPage)]
    pub fn insert_blank_page(
        &mut self,
        at: u32,
        width: Option<f64>,
        height: Option<f64>,
    ) -> Result<(), JsValue> {
        let size = width.zip(height);
        self.doc_mut()?
            .insert_blank_page(at as usize, size)
            .map_err(js_err)
    }

    /// Copy the selected pages of `src` (1-based `spec` or `list`), in that
    /// order, so the first becomes page index `at` (0-based) (D119). `src`
    /// must be another document.
    #[wasm_bindgen(js_name = insertPagesFrom)]
    pub fn insert_pages_from(
        &mut self,
        at: u32,
        src: &RawPdf,
        spec: Option<String>,
        list: Option<Vec<u32>>,
    ) -> Result<(), JsValue> {
        let pages = selection(&src.doc, spec, list)?.ok_or_else(no_pages)?;
        let src = Rc::clone(&src.doc);
        self.doc_mut()?
            .insert_pages_from(at as usize, &src, &pages)
            .map_err(js_err)
    }

    /// Copy the selected pages of this document (1-based `spec` or `list`),
    /// in that order, so the first becomes page index `at` (0-based, counted
    /// before the copy) (D119).
    #[wasm_bindgen(js_name = copyPages)]
    pub fn copy_pages(
        &mut self,
        at: u32,
        spec: Option<String>,
        list: Option<Vec<u32>>,
    ) -> Result<(), JsValue> {
        let pages = selection(&self.doc, spec, list)?.ok_or_else(no_pages)?;
        self.doc_mut()?
            .copy_pages(at as usize, &pages)
            .map_err(js_err)
    }

    /// Geometry of page `page` (0-based, #110): media, crop, bleed, trim
    /// and art boxes (4 numbers each), then rotate, user unit, displayed
    /// width and height.
    /// Render page `page` (0-based, D62). `scale` applies unless `dpi`,
    /// `width` or `height` is given; `format` is 0 RGBA, 1 RGB, 2 gray or
    /// 3 gray and alpha, plus 4 to leave the text out; `background` is `[r, g, b]` (0–1) or empty for white;
    /// `region` is `[x, y, width, height]` of the page at that size to
    /// draw alone, or empty for all of it (plan 3.2).
    /// The pixels stay in this document's buffer in WASM memory (D159),
    /// until its next render or until it is freed. Returns where they are
    /// and their shape: byte offset in the instance's memory, length,
    /// width, height
    /// and channels.
    #[wasm_bindgen(js_name = renderPage)]
    #[allow(clippy::too_many_arguments)]
    pub fn render_page(
        &self,
        page: u32,
        scale: f64,
        dpi: Option<f64>,
        width: Option<u32>,
        height: Option<u32>,
        format: u8,
        background: Vec<f64>,
        transparent: bool,
        annotations: bool,
        region: Vec<u32>,
        max_bytes: Option<u32>,
    ) -> Result<Vec<u32>, JsValue> {
        let o = render_options(
            scale,
            dpi,
            width,
            height,
            format,
            &background,
            transparent,
            annotations,
            &region,
            max_bytes,
        );
        let mut px = self.pixels.borrow_mut();
        let l = self
            .doc
            .render_page_into(page as usize, &o, &mut self.render.borrow_mut(), &mut px)
            .map_err(js_err)?;
        let channels = u32::try_from(l.format.channels()).unwrap_or(4);
        // wasm32: pointers and lengths are u32.
        let at = px.as_ptr() as usize;
        let at = u32::try_from(at).unwrap_or(0);
        let len = u32::try_from(px.len()).unwrap_or(0);
        Ok(vec![at, len, l.width, l.height, channels])
    }

    /// Render page `page` as an image file (#123): a JPEG at
    /// `quality` 1–100, a PNG when it is 0, a PNM (PGM or PPM) when it is
    /// 101 or a PAM when it is 102 (D294). Other arguments as for
    /// `renderPage`. Returns the 12-byte header (width, height, channels of
    /// the pixels rendered) followed by the file.
    #[wasm_bindgen(js_name = renderPageImage)]
    #[allow(clippy::too_many_arguments)]
    pub fn render_page_image(
        &self,
        page: u32,
        scale: f64,
        dpi: Option<f64>,
        width: Option<u32>,
        height: Option<u32>,
        format: u8,
        background: Vec<f64>,
        transparent: bool,
        annotations: bool,
        region: Vec<u32>,
        max_bytes: Option<u32>,
        quality: u8,
    ) -> Result<Vec<u8>, JsValue> {
        let o = render_options(
            scale,
            dpi,
            width,
            height,
            format,
            &background,
            transparent,
            annotations,
            &region,
            max_bytes,
        );
        // Drawn in the document's pixel buffer, which is handed back after
        // encoding, so the canvas is allocated once across renders.
        let mut px = self.pixels.borrow_mut();
        let l = self
            .doc
            .render_page_into(page as usize, &o, &mut self.render.borrow_mut(), &mut px)
            .map_err(js_err)?;
        let p = Pixmap::from_layout(l, std::mem::take(&mut *px));
        let file = match quality {
            IMAGE_PNG => Ok(p.to_png()),
            IMAGE_PNM => p.to_pnm(),
            IMAGE_PAM => p.to_pam(),
            q => p.to_jpeg(q),
        };
        *px = p.data;
        let file = file.map_err(js_err)?;
        let channels = u32::try_from(l.format.channels()).unwrap_or(4);
        let mut out = header(l.width, l.height, channels, file.len());
        out.extend_from_slice(&file);
        Ok(out)
    }

    /// The selected pages (as for `pagesToPdf`) as a comic book archive
    /// (D294): a JPEG a page at `quality` 1–100, or a PNG when it is 0.
    /// Other arguments as for `renderPage`.
    #[wasm_bindgen(js_name = renderCbz)]
    #[allow(clippy::too_many_arguments)]
    pub fn render_cbz(
        &self,
        spec: Option<String>,
        list: Option<Vec<u32>>,
        scale: f64,
        dpi: Option<f64>,
        width: Option<u32>,
        height: Option<u32>,
        format: u8,
        background: Vec<f64>,
        transparent: bool,
        annotations: bool,
        max_bytes: Option<u32>,
        quality: u8,
    ) -> Result<Vec<u8>, JsValue> {
        let pages = match selection(&self.doc, spec, list)? {
            Some(p) => p,
            None => (0..self.doc.page_tree().map_err(js_err)?.pages.len()).collect(),
        };
        let o = render_options(
            scale,
            dpi,
            width,
            height,
            format,
            &background,
            transparent,
            annotations,
            &[],
            max_bytes,
        );
        let quality = (quality != IMAGE_PNG).then_some(quality);
        self.doc.render_cbz(&pages, &o, quality).map_err(js_err)
    }

    /// Page `page`'s text (#126) as plain text, or as HTML (#127).
    #[wasm_bindgen(js_name = pageText)]
    pub fn page_text(
        &self,
        page: u32,
        dedupe: bool,
        ligatures: bool,
        reading_order: bool,
        format: u8,
    ) -> Result<String, JsValue> {
        let o = TextOptions {
            dedupe,
            ligatures,
            reading_order,
        };
        let t = self.doc.page_text(page as usize, &o).map_err(js_err)?;
        // 0 plain text, 1 HTML, 2 plain text dehyphenated (D106).
        Ok(match format {
            1 => t.to_html(),
            2 => t.text_dehyphenated(),
            _ => t.text(),
        })
    }

    /// Matches of `query` on page `page` (#127), flattened: for each
    /// match, its quad count, then 8 numbers per quad.
    #[wasm_bindgen(js_name = searchPage)]
    pub fn search_page(
        &self,
        page: u32,
        query: &str,
        case_sensitive: bool,
    ) -> Result<Vec<f64>, JsValue> {
        let t = self
            .doc
            .page_text(page as usize, &TextOptions::default())
            .map_err(js_err)?;
        let mut out = Vec::new();
        for m in t.search(query, &quire_pdf::SearchOptions { case_sensitive }) {
            #[allow(clippy::cast_precision_loss)]
            out.push(m.len() as f64);
            for q in m {
                for (x, y) in q {
                    out.extend([x, y]);
                }
            }
        }
        Ok(out)
    }

    /// Page `page`'s structured text (#126) as JSON
    /// ([`quire_pdf::TextPage::to_json`]). `chars` is 0 without characters
    /// and 1 with them; 2 is, with them, the text a drawing of the page
    /// shows, which the `word` module of the codecs package reads (D315):
    /// `textPage`'s options don't apply to it, `setRenderLayer`'s do.
    #[wasm_bindgen(js_name = textJson)]
    pub fn text_json(
        &self,
        page: u32,
        dedupe: bool,
        ligatures: bool,
        reading_order: bool,
        chars: u8,
    ) -> Result<String, JsValue> {
        let o = TextOptions {
            dedupe,
            ligatures,
            reading_order,
        };
        let t = if chars == 2 {
            let mut layers = Vec::new();
            take_layers(&mut layers);
            let max = quire_pdf::render::DEFAULT_MAX_RENDER_BYTES;
            self.doc.drawn_text(page as usize, true, &layers, max)
        } else {
            self.doc.page_text(page as usize, &o)
        };
        Ok(t.map_err(js_err)?.to_json(chars != 0))
    }

    #[wasm_bindgen(js_name = pageInfo)]
    pub fn page_info(&self, page: u32) -> Result<Vec<f64>, JsValue> {
        let i = self.doc.page_info(page as usize).map_err(js_err)?;
        let mut v = Vec::with_capacity(24);
        for r in [i.media_box, i.crop_box, i.bleed_box, i.trim_box, i.art_box] {
            v.extend([r.x0, r.y0, r.x1, r.y1]);
        }
        #[allow(clippy::cast_precision_loss)]
        v.extend([i.rotate as f64, i.user_unit, i.width, i.height]);
        Ok(v)
    }

    /// Put the pages in a new order (#102): 1-based `spec` or `list`
    /// naming every page exactly once.
    pub fn reorder(&mut self, spec: Option<String>, list: Option<Vec<u32>>) -> Result<(), JsValue> {
        let order = selection(&self.doc, spec, list)?.ok_or_else(no_pages)?;
        self.doc_mut()?.reorder_pages(&order).map_err(js_err)
    }

    #[wasm_bindgen(js_name = pageCount)]
    pub fn page_count(&self) -> Result<u32, JsValue> {
        let n = self.doc.page_tree().map_err(js_err)?.pages.len();
        u32::try_from(n).map_err(|_| js_err(Error::new(ErrorKind::Internal, "page count overflow")))
    }

    /// `Document::take_missing_glyphs`, for `loadMissingFonts`. A kept glyph
    /// isn't reported again: `clear` drops the render cache, so that the next
    /// render says all it lacks.
    #[wasm_bindgen(js_name = takeMissingGlyphs)]
    pub fn take_missing_glyphs(&mut self, clear: bool) -> Vec<u32> {
        if clear {
            self.render.get_mut().clear();
        }
        self.doc.take_missing_glyphs()
    }

    /// Warnings as a JSON array string.
    #[wasm_bindgen(js_name = warningsJson)]
    pub fn warnings_json(&self) -> String {
        let own = self.doc.warnings();
        let mut s = String::from("[");
        for (i, w) in self.inherited.iter().chain(own.iter()).enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"code\":");
            json_str(&mut s, w.code.as_str());
            s.push_str(",\"msg\":");
            json_str(&mut s, &w.msg);
            obj_offset(&mut s, w.obj, w.offset);
            s.push('}');
        }
        s.push(']');
        s
    }

    /// What the most recent successful save wrote (D212), as eight counts in
    /// the order of `SaveReport`'s fields, or nothing before any save.
    #[wasm_bindgen(js_name = lastSaveReport)]
    pub fn last_save_report(&self) -> Option<Vec<u32>> {
        let r = self.doc.last_save_report()?;
        let n = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        Some(vec![
            n(r.images_considered),
            n(r.images_jpeg),
            n(r.images_palette),
            n(r.images_lossless),
            n(r.images_bilevel),
            n(r.fonts_embedded),
            n(r.fonts_subset),
            n(r.streams_trimmed),
        ])
    }

    /// The lossy image work of a save with these image options, as jobs
    /// to run anywhere with [`run_image_job`] (#54).
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = imageJobs)]
    pub fn image_jobs(
        &self,
        image_quality: u8,
        max_dpi: u32,
        grayscale: bool,
        bilevel: u32,
        min_ssim: u16,
        min_quality: u8,
        min_palette_psnr: u16,
    ) -> RawImageJobs {
        let io = ImageOptions {
            quality: image_quality,
            max_dpi: (max_dpi > 0).then_some(max_dpi),
            grayscale,
            bilevel: (bilevel > 0).then_some(bilevel),
            min_ssim: (min_ssim > 0).then_some(min_ssim),
            min_quality,
            min_palette_psnr: (min_palette_psnr > 0).then_some(min_palette_psnr),
        };
        let jobs = self.doc.image_jobs(&io);
        let results = vec![None; jobs.len()];
        RawImageJobs {
            _doc: Rc::clone(&self.doc),
            jobs,
            results,
        }
    }

    /// [`RawPdf::save_to`] with the image work done by `jobs` (#54): each
    /// job's result, or "keep" where none was set.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = saveToWithImages)]
    pub fn save_to_with_images(
        &self,
        classic: bool,
        compress: u8,
        recompress_flate: bool,
        image_quality: u8,
        max_dpi: u32,
        grayscale: bool,
        bilevel: u32,
        min_ssim: u16,
        min_quality: u8,
        min_palette_psnr: u16,
        subset_fonts: bool,
        content: u8,
        jobs: &RawImageJobs,
        encrypt: Option<RawEncrypt>,
        sink: &JsSink,
    ) -> Result<f64, JsValue> {
        let opts = SaveOptions {
            encrypt: encrypt.map(|e| e.0),
            xref_stream: !classic,
            compress: compress > 0,
            compress_level: compress.clamp(1, 9),
            recompress_flate,
            images: Some(ImageOptions {
                quality: image_quality,
                max_dpi: (max_dpi > 0).then_some(max_dpi),
                grayscale,
                bilevel: (bilevel > 0).then_some(bilevel),
                min_ssim: (min_ssim > 0).then_some(min_ssim),
                min_quality,
                min_palette_psnr: (min_palette_psnr > 0).then_some(min_palette_psnr),
            }),
            subset_fonts,
            trim_vectors: content & 1 != 0,
            clean: content & 2 != 0,
            grayscale_content: content & 4 != 0,
            strip_hidden: content & 8 != 0,
            ..SaveOptions::default()
        };
        let results: std::collections::HashMap<_, _> = jobs
            .jobs
            .iter()
            .zip(&jobs.results)
            .filter_map(|(j, r)| Some((j.id, r.clone()?)))
            .collect();
        let mut bridge = Bridge {
            js: sink,
            err: None,
        };
        match self.doc.save_to_with_images(&opts, &mut bridge, &results) {
            Ok(n) => Ok(n as f64),
            Err(e) => Err(bridge.err.take().unwrap_or_else(|| js_err(e))),
        }
    }

    /// Serialize into `sink` (#53): `sink.begin(total)` once with the exact
    /// size, then `sink.write(chunk)` in order. Each chunk is a view into
    /// WASM memory, valid only during the call. `image_quality` enables
    /// lossy image recompression (D23); `max_dpi` 0 keeps every image's
    /// pixel size; `grayscale` converts colour images to gray (D134);
    /// `bilevel` (dpi, 0 off) stores black-and-white scans as 1-bit (D135);
    /// `min_ssim` (thousandths, 0 off) picks each JPEG's quality from
    /// `min_quality` to `image_quality` by similarity (D136);
    /// `min_palette_psnr` (tenths of a dB, 0 off) offers images a palette
    /// (D137); `content` flags trim vector precision (1, D133), clean
    /// (2, D142), gray content colours (4, D146) and strip hidden data
    /// (8, D219). Returns the size.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = saveTo)]
    pub fn save_to(
        &self,
        classic: bool,
        compress: u8,
        recompress_flate: bool,
        image_quality: Option<u8>,
        max_dpi: u32,
        grayscale: bool,
        bilevel: u32,
        min_ssim: u16,
        min_quality: u8,
        min_palette_psnr: u16,
        incremental: bool,
        subset_fonts: bool,
        content: u8,
        encrypt: Option<RawEncrypt>,
        sink: &JsSink,
    ) -> Result<f64, JsValue> {
        let opts = SaveOptions {
            encrypt: encrypt.map(|e| e.0),
            xref_stream: !classic,
            compress: compress > 0,
            compress_level: compress.clamp(1, 9),
            recompress_flate,
            images: image_quality.map(|quality| ImageOptions {
                quality,
                max_dpi: (max_dpi > 0).then_some(max_dpi),
                grayscale,
                bilevel: (bilevel > 0).then_some(bilevel),
                min_ssim: (min_ssim > 0).then_some(min_ssim),
                min_quality,
                min_palette_psnr: (min_palette_psnr > 0).then_some(min_palette_psnr),
            }),
            incremental,
            subset_fonts,
            trim_vectors: content & 1 != 0,
            clean: content & 2 != 0,
            grayscale_content: content & 4 != 0,
            strip_hidden: content & 8 != 0,
            ..SaveOptions::default()
        };
        let mut bridge = Bridge {
            js: sink,
            err: None,
        };
        match self.doc.save_to(&opts, &mut bridge) {
            Ok(n) => Ok(n as f64),
            // A JS exception from the sink is rethrown as it was.
            Err(e) => Err(bridge.err.take().unwrap_or_else(|| js_err(e))),
        }
    }

    // ---- Object API (#142, D143): values in `quire_pdf::wire` form ----

    /// Object `num gen` as one level of values (references not followed).
    #[wasm_bindgen(js_name = objectWire)]
    pub fn object_wire(&self, num: u32, generation: u32) -> Result<Vec<u8>, JsValue> {
        let id = obj_id(num, generation)?;
        let mut out = Vec::new();
        quire_pdf::wire::encode(self.doc.get(id).map_err(js_err)?, &mut out);
        Ok(out)
    }

    /// The trailer dictionary.
    #[wasm_bindgen(js_name = trailerWire)]
    pub fn trailer_wire(&self) -> Vec<u8> {
        let mut out = Vec::new();
        quire_pdf::wire::encode(
            &quire_pdf::Object::Dict(self.doc.trailer().clone()),
            &mut out,
        );
        out
    }

    /// Every object that exists, as number and generation pairs.
    #[wasm_bindgen(js_name = objectRefs)]
    pub fn object_refs(&self) -> Vec<u32> {
        self.doc
            .object_ids()
            .iter()
            .flat_map(|id| [id.num, u32::from(id.generation)])
            .collect()
    }

    /// Page `page`'s dictionary reference, as number and generation.
    #[wasm_bindgen(js_name = pageRef)]
    pub fn page_ref(&self, page: u32) -> Result<Vec<u32>, JsValue> {
        let tree = self.doc.page_tree().map_err(js_err)?;
        let p = tree
            .pages
            .get(page as usize)
            .ok_or_else(|| js_err(Error::new(ErrorKind::InvalidArgument, "page out of range")))?;
        Ok(vec![p.id.num, u32::from(p.id.generation)])
    }

    /// Replace object `num gen`, which must exist with that generation.
    #[wasm_bindgen(js_name = setObjectWire)]
    pub fn set_object_wire(
        &mut self,
        num: u32,
        generation: u32,
        value: &[u8],
    ) -> Result<(), JsValue> {
        let id = existing(&self.doc, num, generation)?;
        let obj = self.wire_value(value)?;
        self.doc_mut()?.set(id, obj);
        Ok(())
    }

    /// Add an object; returns its number (generation 0).
    #[wasm_bindgen(js_name = addObjectWire)]
    pub fn add_object_wire(&mut self, value: &[u8]) -> Result<u32, JsValue> {
        let obj = self.wire_value(value)?;
        Ok(self.doc_mut()?.add(obj).map_err(js_err)?.num)
    }

    /// A stream's data: raw (as stored) or with its filters undone.
    #[wasm_bindgen(js_name = streamData)]
    pub fn stream_data(
        &self,
        num: u32,
        generation: u32,
        decoded: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let id = obj_id(num, generation)?;
        let quire_pdf::Object::Stream(s) = self.doc.get(id).map_err(js_err)? else {
            return Err(js_err(Error::new(
                ErrorKind::InvalidArgument,
                "not a stream",
            )));
        };
        if decoded {
            self.doc.decoded_alone(s).map_err(js_err)
        } else {
            self.doc.raw(s).map(<[u8]>::to_vec).map_err(js_err)
        }
    }

    /// Replace (`num` > 0) or add (`num` 0) a stream; returns its number.
    /// `data` undefined keeps an existing stream's data. With `encode`, the
    /// data is given decoded and is deflated on save; the dictionary may
    /// not name a filter then.
    #[wasm_bindgen(js_name = setStreamWire)]
    pub fn set_stream_wire(
        &mut self,
        num: u32,
        generation: u32,
        dict: &[u8],
        data: Option<Vec<u8>>,
        encode: bool,
    ) -> Result<u32, JsValue> {
        let depth = self.doc.limits().max_nesting_depth;
        let dict = quire_pdf::wire::decode_dict(dict, depth).map_err(js_err)?;
        let invalid = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_string()));
        if encode && (dict.get(b"Filter").is_some() || dict.get(b"DecodeParms").is_some()) {
            return Err(invalid(
                "encode can't be combined with a /Filter or /DecodeParms in the dictionary",
            ));
        }
        let id = if num == 0 {
            None
        } else {
            Some(existing(&self.doc, num, generation)?)
        };
        let data = match (data, id) {
            (Some(bytes), _) => quire_pdf::StreamData::Owned {
                bytes,
                encoded: !encode,
            },
            (None, Some(id)) => match self.doc.get(id).map_err(js_err)? {
                quire_pdf::Object::Stream(s) if !encode => s.data.clone(),
                quire_pdf::Object::Stream(_) => return Err(invalid("encode needs data")),
                _ => return Err(invalid("not a stream; give the data")),
            },
            (None, None) => return Err(invalid("a new stream needs data")),
        };
        let obj = quire_pdf::Object::Stream(Box::new(quire_pdf::Stream { dict, data }));
        let doc = self.doc_mut()?;
        match id {
            Some(id) => {
                doc.set(id, obj);
                Ok(id.num)
            }
            None => Ok(doc.add(obj).map_err(js_err)?.num),
        }
    }

    /// Set or remove (empty `value`) a trailer entry a caller may own:
    /// `/Root` (a reference), `/Info` (a reference) or `/ID` (two strings).
    #[wasm_bindgen(js_name = setTrailerEntry)]
    pub fn set_trailer_entry(&mut self, key: &str, value: &[u8]) -> Result<(), JsValue> {
        use quire_pdf::Object as O;
        let invalid = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_string()));
        let obj = if value.is_empty() {
            None
        } else {
            Some(self.wire_value(value)?)
        };
        let ok = match (key, &obj) {
            ("Root", None) => return Err(invalid("/Root can't be removed")),
            ("Root" | "Info", Some(O::Ref(_))) | ("Info" | "ID", None) => true,
            ("ID", Some(O::Array(a))) => {
                a.len() == 2 && a.iter().all(|o| matches!(o, O::String(_)))
            }
            ("Root" | "Info" | "ID", _) => false,
            _ => {
                return Err(invalid(
                    "only /Root, /Info and /ID can be set; the writer owns the other trailer keys",
                ));
            }
        };
        if !ok {
            return Err(invalid(match key {
                "ID" => "/ID must be an array of two strings",
                _ => "/Root and /Info must be references",
            }));
        }
        let doc = self.doc_mut()?;
        let t = doc.trailer_mut();
        match obj {
            Some(o) => {
                t.insert(quire_pdf::Name::from(key), o);
            }
            None => {
                t.remove(key.as_bytes());
            }
        }
        Ok(())
    }
}

impl RawPdf {
    fn wire_value(&self, value: &[u8]) -> Result<quire_pdf::Object, JsValue> {
        quire_pdf::wire::decode(value, self.doc.limits().max_nesting_depth).map_err(js_err)
    }
}

fn obj_id(num: u32, generation: u32) -> Result<ObjId, JsValue> {
    let generation = u16::try_from(generation).map_err(|_| {
        js_err(Error::new(
            ErrorKind::InvalidArgument,
            "generation past 65535",
        ))
    })?;
    // Object 0 reads as null (files do refer to it); `existing` refuses
    // writes to it.
    Ok(ObjId::new(num, generation))
}

/// `num gen` as an object that exists with that generation.
fn existing(doc: &Document, num: u32, generation: u32) -> Result<ObjId, JsValue> {
    let id = obj_id(num, generation)?;
    if num == 0 {
        return Err(js_err(Error::new(
            ErrorKind::InvalidArgument,
            "object 0 can't be written",
        )));
    }
    match doc.generation(num) {
        Some(g) if g == id.generation => Ok(id),
        Some(g) => Err(js_err(Error::new(
            ErrorKind::InvalidArgument,
            format!("object {num} has generation {g}, not {generation}"),
        ))),
        None => Err(js_err(Error::new(
            ErrorKind::InvalidArgument,
            format!("object {num} doesn't exist; add new objects with addObject"),
        ))),
    }
}

/// Encryption for one save (D118), built by `api.js` with a fresh seed
/// from `crypto.getRandomValues` and consumed by the save.
#[wasm_bindgen]
pub struct RawEncrypt(Encryption);

#[wasm_bindgen]
impl RawEncrypt {
    /// `permissions` bits: 1 print, 2 print high quality, 4 modify, 8 copy,
    /// 16 annotate, 32 fill forms, 64 accessibility, 128 assemble.
    #[wasm_bindgen(constructor)]
    pub fn new(
        aes128: bool,
        user: String,
        owner: Option<String>,
        permissions: u32,
        seed: &[u8],
    ) -> Result<RawEncrypt, JsValue> {
        let seed: [u8; 32] = seed.try_into().map_err(|_| {
            js_err(Error::new(
                ErrorKind::InvalidArgument,
                "seed must be 32 bytes",
            ))
        })?;
        let on = |bit: u32| permissions & bit != 0;
        Ok(RawEncrypt(Encryption {
            method: if aes128 {
                EncryptMethod::Aes128
            } else {
                EncryptMethod::Aes256
            },
            user_password: user,
            owner_password: owner,
            permissions: Permissions {
                print: on(1),
                print_high_quality: on(2),
                modify: on(4),
                copy: on(8),
                annotate: on(16),
                fill_forms: on(32),
                accessibility: on(64),
                assemble: on(128),
            },
            seed,
        }))
    }
}

/// Image jobs of one save (#54) and the results collected for them.
#[wasm_bindgen]
pub struct RawImageJobs {
    /// Keeps the document shared while the jobs run, so edits to it fail
    /// until they are done (the jobs describe its images as they were).
    _doc: Rc<Document>,
    jobs: Vec<ImageJob>,
    results: Vec<Option<Vec<u8>>>,
}

#[wasm_bindgen]
impl RawImageJobs {
    pub fn count(&self) -> u32 {
        u32::try_from(self.jobs.len()).unwrap_or(u32::MAX)
    }

    /// Job `i`, encoded; pass it to `runImageJob` (here or in a worker).
    pub fn job(&self, i: u32) -> Result<Vec<u8>, JsValue> {
        self.jobs
            .get(i as usize)
            .map(|j| j.data.clone())
            .ok_or_else(|| js_err(Error::new(ErrorKind::InvalidArgument, "no such image job")))
    }

    /// Record job `i`'s result from `runImageJob`.
    #[wasm_bindgen(js_name = setResult)]
    pub fn set_result(&mut self, i: u32, result: Vec<u8>) -> Result<(), JsValue> {
        let slot = self
            .results
            .get_mut(i as usize)
            .ok_or_else(|| js_err(Error::new(ErrorKind::InvalidArgument, "no such image job")))?;
        *slot = Some(result);
        Ok(())
    }
}

/// Run one image job (#54). Pure: the same bytes give the same result in
/// any instance of this module, which is what lets a pool of workers share
/// a save's image work.
#[wasm_bindgen(js_name = runImageJob)]
pub fn run_image_job(job: &[u8]) -> Vec<u8> {
    quire_pdf::run_image_job(job)
}

#[wasm_bindgen]
extern "C" {
    /// `{ begin(total), write(chunk) }` from JS.
    pub type JsSink;
    #[wasm_bindgen(method, catch)]
    fn begin(this: &JsSink, total: f64) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn write(this: &JsSink, chunk: &[u8]) -> Result<(), JsValue>;
}

struct Bridge<'a> {
    js: &'a JsSink,
    err: Option<JsValue>,
}

impl Sink for Bridge<'_> {
    fn begin(&mut self, total: u64) -> quire_pdf::Result<()> {
        self.js.begin(total as f64).map_err(|e| {
            self.err = Some(e);
            Error::new(ErrorKind::InvalidArgument, "the output sink threw")
        })
    }

    fn write(&mut self, bytes: &[u8]) -> quire_pdf::Result<()> {
        self.js.write(bytes).map_err(|e| {
            self.err = Some(e);
            Error::new(ErrorKind::InvalidArgument, "the output sink threw")
        })
    }
}

/// A prepared signature (D38): the update is written and waits for the
/// signature value.
#[wasm_bindgen]
pub struct RawSignature {
    inner: Option<PreparedSignature>,
}

#[wasm_bindgen]
impl RawSignature {
    fn live(&self) -> Result<&PreparedSignature, JsValue> {
        self.inner.as_ref().ok_or_else(|| {
            js_err(Error::new(
                ErrorKind::InvalidArgument,
                "signature already finished",
            ))
        })
    }

    /// The DER signed attributes to sign.
    #[wasm_bindgen(js_name = signedAttributes)]
    pub fn signed_attributes(&self) -> Result<Vec<u8>, JsValue> {
        Ok(self.live()?.signed_attributes().to_vec())
    }

    #[wasm_bindgen(js_name = digestAlgorithm)]
    pub fn digest_algorithm(&self) -> Result<String, JsValue> {
        Ok(self.live()?.digest_algorithm().as_str().to_owned())
    }

    #[wasm_bindgen(js_name = keyType)]
    pub fn key_type(&self) -> Result<String, JsValue> {
        Ok(self.live()?.key_type().as_str().to_owned())
    }

    /// An RFC 3161 request for `signature`.
    #[wasm_bindgen(js_name = timestampRequest)]
    pub fn timestamp_request(&mut self, signature: &[u8]) -> Result<Vec<u8>, JsValue> {
        let p = self.inner.as_mut().ok_or_else(|| {
            js_err(Error::new(
                ErrorKind::InvalidArgument,
                "signature already finished",
            ))
        })?;
        p.timestamp_request(signature).map_err(js_err)
    }

    /// Step 2: the signed file. Usable once.
    pub fn finish(
        &mut self,
        signature: &[u8],
        timestamp_response: Option<Vec<u8>>,
    ) -> Result<Vec<u8>, JsValue> {
        let p = self.inner.take().ok_or_else(|| {
            js_err(Error::new(
                ErrorKind::InvalidArgument,
                "signature already finished",
            ))
        })?;
        p.finish(signature, timestamp_response.as_deref())
            .map_err(js_err)
    }
}

/// One merge input: document, its inherited warnings, 0-based page selection.
type Input = (
    Rc<Document>,
    Rc<[Warning]>,
    Option<Vec<usize>>,
    Option<String>,
);

/// Collects merge inputs; `run` produces the merged handle.
#[wasm_bindgen]
#[derive(Default)]
pub struct RawMerge {
    inputs: Vec<Input>,
}

#[wasm_bindgen]
impl RawMerge {
    #[wasm_bindgen(constructor)]
    pub fn new() -> RawMerge {
        RawMerge::default()
    }

    /// Add `pdf`. `spec` is a 1-based range string; `list` is a 1-based page
    /// list; at most one is given (neither = all pages). `title` names its
    /// bookmark when `run` is asked for bookmarks (D58).
    pub fn add(
        &mut self,
        pdf: &RawPdf,
        spec: Option<String>,
        list: Option<Vec<u32>>,
        title: Option<String>,
    ) -> Result<(), JsValue> {
        let pages = selection(&pdf.doc, spec, list)?;
        self.inputs
            .push((Rc::clone(&pdf.doc), Rc::clone(&pdf.inherited), pages, title));
        Ok(())
    }

    /// Merge the inputs; with `bookmarks`, one outline item per input (D58);
    /// with `drop_structure_tree`, no tagging in the output (D190).
    pub fn run(&self, bookmarks: bool, drop_structure_tree: bool) -> Result<RawPdf, JsValue> {
        let inputs: Vec<MergeInput<'_>> = self
            .inputs
            .iter()
            .map(|(doc, _, pages, _)| MergeInput {
                doc,
                pages: pages.as_deref(),
            })
            .collect();
        let mut opts = MergeOptions::default();
        opts.bookmarks = bookmarks;
        opts.drop_structure_tree = drop_structure_tree;
        opts.titles = self.inputs.iter().map(|i| i.3.clone()).collect();
        let out = quire_pdf::merge_with(&inputs, &opts).map_err(js_err)?;
        let mut inherited = Vec::new();
        for (doc, inh, _, _) in &self.inputs {
            inherited.extend(inh.iter().cloned());
            inherited.extend(doc.warnings());
        }
        Ok(RawPdf {
            doc: Rc::new(out),
            inherited: Rc::from(inherited),
            render: RefCell::default(),
            pixels: RefCell::default(),
        })
    }
}

impl RawPdf {
    /// The document for an edit; fails while a pending merge holds it.
    /// Each edit is an undo step of its own (D297).
    fn doc_mut(&mut self) -> Result<&mut Document, JsValue> {
        let doc = Rc::get_mut(&mut self.doc).ok_or_else(|| {
            js_err(Error::new(
                ErrorKind::InvalidArgument,
                "this Pdf is in use by a pending merge or saveAsync",
            ))
        })?;
        doc.checkpoint();
        Ok(doc)
    }
}

/// The options `open` and `openPartial` share.
fn open_options(
    strict: bool,
    limits: Option<Vec<f64>>,
    password: Option<String>,
) -> Result<OpenOptions, JsValue> {
    Ok(OpenOptions {
        strict,
        limits: build_limits(limits.as_deref())?,
        password,
        cid_maps: CID_MAPS.with(|m| m.borrow().clone()),
        codecs: codecs(),
    })
}

/// Open `data` as `format` says (`auto` when `None`).
fn open_bytes(data: Vec<u8>, opts: OpenOptions, format: Option<&str>) -> Result<Document, JsValue> {
    use quire_pdf::formats::{self, Format};
    let format = match format {
        None | Some("auto") => formats::detect(&data),
        Some("pdf") => Format::Pdf,
        Some("cbz") => Format::Zip,
        Some("cbt") => Format::Tar,
        Some("image") => Format::Image,
        Some(_) => {
            return Err(js_err(Error::new(
                ErrorKind::InvalidArgument,
                "format must be auto, pdf, cbz, cbt or image",
            )));
        }
    };
    match format {
        Format::Pdf => Document::open(data, opts),
        f => formats::open_as(&data, f, opts),
    }
    .map_err(js_err)
}

/// Byte ranges as flat `start, end` pairs. They lie within a buffer, so fit.
fn range_pairs(ranges: &[std::ops::Range<usize>]) -> Vec<u32> {
    ranges
        .iter()
        .flat_map(|r| [r.start, r.end])
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
        .collect()
}

fn no_pages() -> JsValue {
    js_err(Error::new(ErrorKind::InvalidArgument, "no pages selected"))
}

/// A page selection from JS: `spec` a 1-based range string, `list` 1-based
/// page numbers, at most one given; `None` when neither is (all pages).
/// Returns 0-based indices.
fn selection(
    doc: &Document,
    spec: Option<String>,
    list: Option<Vec<u32>>,
) -> Result<Option<Vec<usize>>, JsValue> {
    Ok(match (spec, list) {
        (Some(spec), _) => {
            let count = doc.page_tree().map_err(js_err)?.pages.len();
            Some(quire_pdf::parse_page_ranges(&spec, count).map_err(js_err)?)
        }
        (None, Some(list)) => Some(
            list.iter()
                .map(|&n| {
                    (n as usize).checked_sub(1).ok_or_else(|| {
                        js_err(Error::new(
                            ErrorKind::InvalidArgument,
                            "page numbers are 1-based",
                        ))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        (None, None) => None,
    })
}

fn build_limits(v: Option<&[f64]>) -> Result<Limits, JsValue> {
    let mut l = Limits::default();
    let Some(v) = v else { return Ok(l) };
    if v.len() != 8 {
        return Err(js_err(Error::new(
            ErrorKind::InvalidArgument,
            "limits must have 8 entries",
        )));
    }
    let get = |i: usize| -> Result<Option<u64>, JsValue> {
        let x = v[i];
        if x.is_nan() {
            return Ok(None);
        }
        if !(x >= 0.0 && x.fract() == 0.0 && x <= 9_007_199_254_740_991.0) {
            return Err(js_err(Error::new(
                ErrorKind::InvalidArgument,
                "limits must be non-negative integers",
            )));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(Some(x as u64))
    };
    let small = |x: u64| u32::try_from(x).unwrap_or(u32::MAX);
    if let Some(x) = get(0)? {
        l.max_file_size = x
    }
    if let Some(x) = get(1)? {
        l.max_objects = x
    }
    if let Some(x) = get(2)? {
        l.max_stream_decoded = x
    }
    if let Some(x) = get(3)? {
        l.max_total_decoded = x
    }
    if let Some(x) = get(4)? {
        l.max_nesting_depth = small(x)
    }
    if let Some(x) = get(5)? {
        l.max_resolve_depth = small(x)
    }
    if let Some(x) = get(6)? {
        l.max_xref_sections = small(x)
    }
    if let Some(x) = get(7)? {
        l.max_warnings_per_code = usize::try_from(x).unwrap_or(usize::MAX)
    }
    Ok(l)
}

fn error_code(e: &Error) -> String {
    if let Some(c) = e.code {
        return c.as_str().to_string();
    }
    match e.kind {
        ErrorKind::Syntax => "syntax".into(),
        ErrorKind::Xref => "xref".into(),
        ErrorKind::Unsupported => "unsupported".into(),
        ErrorKind::Encrypted => "encrypted".into(),
        ErrorKind::Password => "password".into(),
        ErrorKind::InvalidArgument => "invalid-argument".into(),
        ErrorKind::Internal => "internal".into(),
        ErrorKind::Limit(k) => format!(
            "limit:{}",
            match k {
                LimitKind::FileSize => "file-size",
                LimitKind::ObjectCount => "objects",
                LimitKind::StreamDecoded => "decoded-per-stream",
                LimitKind::TotalDecoded => "decoded-per-document",
                LimitKind::NestingDepth => "nesting-depth",
                LimitKind::ResolveDepth => "ref-chain-depth",
                LimitKind::XrefSections => "xref-sections",
                LimitKind::Work => "work",
            }
        ),
    }
}

/// Encode an engine error as a JSON string for `js/api.js`.
fn js_err(e: Error) -> JsValue {
    let mut s = String::from("{\"code\":");
    json_str(&mut s, &error_code(&e));
    s.push_str(",\"msg\":");
    json_str(&mut s, e.message());
    obj_offset(&mut s, e.obj, e.offset);
    s.push('}');
    JsValue::from_str(&s)
}

fn obj_offset(s: &mut String, obj: Option<ObjId>, offset: Option<u64>) {
    if let Some(id) = obj {
        let _ = write!(s, ",\"objId\":[{},{}]", id.num, id.generation);
    }
    if let Some(o) = offset {
        let _ = write!(s, ",\"offset\":{o}");
    }
}

fn json_str(s: &mut String, v: &str) {
    s.push('"');
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(s, "\\u{:04x}", c as u32);
            }
            c => s.push(c),
        }
    }
    s.push('"');
}

/// Outline items as a JSON array (D60).
fn outline_items_json(s: &mut String, items: &[OutlineItem]) {
    s.push('[');
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push('{');
        if let Some(id) = it.id {
            let _ = write!(s, "\"id\":{},", id.num);
        }
        s.push_str("\"title\":");
        json_str(s, &it.title);
        target_json(s, &it.target);
        let _ = write!(
            s,
            ",\"open\":{},\"bold\":{},\"italic\":{}",
            it.open, it.bold, it.italic
        );
        if let Some([r, g, b]) = it.color {
            let _ = write!(s, ",\"color\":[{r},{g},{b}]");
        }
        s.push_str(",\"children\":");
        outline_items_json(s, &it.children);
        s.push('}');
    }
    s.push(']');
}

/// A target's JSON fields, each after a comma: `"page"` and `"view"`,
/// `"uri"`, or `"other":true`; nothing for no target.
#[inline(never)]
fn target_json(s: &mut String, target: &OutlineTarget) {
    let opt = |s: &mut String, v: Option<f64>| match v {
        Some(x) => {
            let _ = write!(s, "{x}");
        }
        None => s.push_str("null"),
    };
    match target {
        OutlineTarget::Page { page, view } => {
            let _ = write!(s, ",\"page\":{page},\"view\":{{\"type\":");
            let (name, keys, vals): (&str, &[&str], [Option<f64>; 4]) = match *view {
                View::Xyz { left, top, zoom } => {
                    ("XYZ", &["left", "top", "zoom"], [left, top, zoom, None])
                }
                View::Fit => ("Fit", &[], [None; 4]),
                View::FitH { top } => ("FitH", &["top"], [top, None, None, None]),
                View::FitV { left } => ("FitV", &["left"], [left, None, None, None]),
                View::FitR {
                    left,
                    bottom,
                    right,
                    top,
                } => (
                    "FitR",
                    &["left", "bottom", "right", "top"],
                    [Some(left), Some(bottom), Some(right), Some(top)],
                ),
                View::FitB => ("FitB", &[], [None; 4]),
                View::FitBH { top } => ("FitBH", &["top"], [top, None, None, None]),
                View::FitBV { left } => ("FitBV", &["left"], [left, None, None, None]),
            };
            json_str(s, name);
            for (k, v) in keys.iter().zip(vals) {
                s.push(',');
                json_str(s, k);
                s.push(':');
                opt(s, v);
            }
            s.push('}');
        }
        OutlineTarget::Uri(u) => {
            s.push_str(",\"uri\":");
            json_str(s, u);
        }
        OutlineTarget::Other => s.push_str(",\"other\":true"),
        _ => {}
    }
}

/// A `View` from its kind (0 XYZ, 1 Fit, 2 FitH, 3 FitV, 4 FitR, 5 FitB,
/// 6 FitBH, 7 FitBV) and four numbers (NaN is null).
#[inline(never)]
fn view_of(kind: u8, nums: &[f64]) -> Result<View, JsValue> {
    let bad = |m: &str| js_err(Error::new(ErrorKind::InvalidArgument, m.to_string()));
    let num = |k: usize| nums.get(k).copied().filter(|x| !x.is_nan());
    let req = |k: usize| num(k).ok_or_else(|| bad("FitR needs left, bottom, right and top"));
    Ok(match kind {
        0 => View::Xyz {
            left: num(0),
            top: num(1),
            zoom: num(2),
        },
        1 => View::Fit,
        2 => View::FitH { top: num(0) },
        3 => View::FitV { left: num(0) },
        4 => View::FitR {
            left: req(0)?,
            bottom: req(1)?,
            right: req(2)?,
            top: req(3)?,
        },
        5 => View::FitB,
        6 => View::FitBH { top: num(0) },
        7 => View::FitBV { left: num(0) },
        _ => return Err(bad("unknown view")),
    })
}

/// Width, height and channels as little-endian u32s: the 12-byte header
/// in front of `renderPageImage` output.
/// `room` more bytes are reserved for what follows it.
fn header(width: u32, height: u32, channels: u32, room: usize) -> Vec<u8> {
    let mut head = Vec::with_capacity(room.saturating_add(12));
    head.extend_from_slice(&width.to_le_bytes());
    head.extend_from_slice(&height.to_le_bytes());
    head.extend_from_slice(&channels.to_le_bytes());
    head
}

/// The values of an image's `quality` argument that pick a file type;
/// 1–100 are a JPEG at that quality.
const IMAGE_PNG: u8 = 0;
const IMAGE_PNM: u8 = 101;
const IMAGE_PAM: u8 = 102;

/// The choices `setRenderLayer` left, once.
#[inline(never)]
fn take_layers(into: &mut Vec<(ObjId, bool)>) {
    *into = LAYERS.take();
}

/// `VectorOptions` for `renderPageSvg` and `pagesToPdf`, with the
/// registered substitute fonts and codecs.
fn vector_options(annotations: bool, raster_dpi: f64) -> quire_pdf::render::VectorOptions {
    let mut o = quire_pdf::render::VectorOptions::default();
    take_layers(&mut o.layers);
    o.annotations = annotations;
    o.raster_dpi = raster_dpi;
    o.fonts = FONTS.with(|f| f.borrow().clone());
    o.codecs = codecs();
    o
}

/// `RenderOptions` from `renderPage`'s arguments, which JS has checked.
#[allow(clippy::too_many_arguments)]
fn render_options(
    scale: f64,
    dpi: Option<f64>,
    width: Option<u32>,
    height: Option<u32>,
    format: u8,
    background: &[f64],
    transparent: bool,
    annotations: bool,
    region: &[u32],
    max_bytes: Option<u32>,
) -> RenderOptions {
    let mut o = RenderOptions::default();
    o.scale = scale;
    o.dpi = dpi;
    o.width = width;
    o.height = height;
    // Bit 2 of `format` leaves the text out.
    o.text = format < 4;
    o.format = match format & 3 {
        1 => PixelFormat::Rgb,
        2 => PixelFormat::Gray,
        3 => PixelFormat::GrayAlpha,
        _ => PixelFormat::Rgba,
    };
    if let [r, g, b] = background {
        o.background = [*r, *g, *b];
    }
    o.transparent = transparent;
    o.annotations = annotations;
    if let [x, y, w, h] = region {
        o.region = Some([*x, *y, *w, *h]);
    }
    if let Some(m) = max_bytes {
        o.max_bytes = m as usize;
    }
    o.fonts = FONTS.with(|f| f.borrow().clone());
    o.codecs = codecs();
    take_layers(&mut o.layers);
    o
}
