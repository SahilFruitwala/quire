//! Listing and extracting images and fonts (D296).
//!
//! The same calls as the JavaScript binding's (D271), with the same results:
//! the order of the walk, its limits, which files are returned as stored and
//! what is refused are theirs. Everything read from the file is hostile: any
//! value may be missing, of the wrong type, or part of a cycle.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::codecs::Codecs;
use crate::document::{Document, OpenOptions};
use crate::error::{Error, ErrorKind, LimitKind, Result, Warning, WarningCode};
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};

static NULL: Object = Object::Null;

/// Far past any real page tree; also ends a `/Parent` loop.
const MAX_PARENTS: usize = 256;
/// Pages that share resources through different dictionaries make a list of
/// pages × objects from a small file. Real files stay under a million steps.
const MAX_STEPS: usize = 10_000_000;
/// The renderer doesn't draw larger images.
const MAX_PIXELS: f64 = (1u64 << 28) as f64;
/// Most references followed one after another.
const MAX_REFS: usize = 100;

const FONT_TYPES: [&[u8]; 7] = [
    b"Type0",
    b"Type1",
    b"MMType1",
    b"TrueType",
    b"Type3",
    b"CIDFontType0",
    b"CIDFontType2",
];
/// What the renderer reads of an image dictionary. The rest (`/Metadata`,
/// `/OC`, `/StructParent`, …) would drag in other parts of the file.
const IMAGE_KEYS: [&[u8]; 14] = [
    b"Subtype",
    b"Width",
    b"Height",
    b"BitsPerComponent",
    b"ColorSpace",
    b"Decode",
    b"ImageMask",
    b"Filter",
    b"DecodeParms",
    b"SMask",
    b"Mask",
    b"SMaskInData",
    b"Matte",
    b"Intent",
];
const SPACE_NAMES: [&[u8]; 9] = [
    b"DeviceGray",
    b"DeviceRGB",
    b"DeviceCMYK",
    b"G",
    b"RGB",
    b"CMYK",
    b"CalGray",
    b"CalRGB",
    b"CalCMYK",
];
const DATA_FILTERS: [&[u8]; 5] = [
    b"FlateDecode",
    b"LZWDecode",
    b"ASCII85Decode",
    b"ASCIIHexDecode",
    b"RunLengthDecode",
];

// ---- public types ---------------------------------------------------------

/// An image XObject the resources lead to ([`Document::images`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageEntry {
    pub id: ObjId,
    /// `/Width` and `/Height`, as the dictionary gives them.
    pub width: u64,
    pub height: u64,
    pub bits_per_component: Option<u32>,
    /// The colour space, or its family when it is an array.
    pub color_space: Option<String>,
    /// The last filter of `/Filter`.
    pub filter: Option<String>,
    /// `/ImageMask`.
    pub stencil: bool,
    /// The image `/SMask`, or else the `/Mask` image.
    pub mask: Option<ObjId>,
    /// The pages (0-based) whose resources lead to it; empty when only the
    /// form's `/DR` does.
    pub pages: Vec<usize>,
}

/// The kind of file an embedded font program is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFormat {
    Pfb,
    Ttf,
    Otf,
    Cff,
}

impl FontFormat {
    /// The file extension, as the JavaScript `format`.
    pub fn as_str(self) -> &'static str {
        match self {
            FontFormat::Pfb => "pfb",
            FontFormat::Ttf => "ttf",
            FontFormat::Otf => "otf",
            FontFormat::Cff => "cff",
        }
    }
}

/// A font the resources lead to ([`Document::fonts`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontEntry {
    /// `None` for a font dictionary written directly in the resources.
    pub id: Option<ObjId>,
    /// `/BaseFont` without the subset prefix.
    pub name: String,
    /// The name had a subset prefix (`ABCDEF+`).
    pub subset: bool,
    /// The `/Subtype`; for a Type 0 font, its descendant's.
    pub font_type: String,
    /// `/Encoding`, when it is a name.
    pub encoding: Option<String>,
    /// The kind of the embedded program.
    pub format: Option<FontFormat>,
    /// The embedded program's stream.
    pub file: Option<ObjId>,
    /// The pages (0-based) whose resources lead to it.
    pub pages: Vec<usize>,
}

/// The kind of file an extracted image is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFile {
    Jpeg,
    /// A JPEG 2000 file.
    Jp2,
    /// A bare JPEG 2000 codestream.
    J2k,
    Png,
}

impl ImageFile {
    /// The media type.
    pub fn mime(self) -> &'static str {
        match self {
            ImageFile::Jpeg => "image/jpeg",
            ImageFile::Jp2 => "image/jp2",
            ImageFile::J2k => "image/j2c",
            ImageFile::Png => "image/png",
        }
    }

    /// The file extension.
    pub fn ext(self) -> &'static str {
        match self {
            ImageFile::Jpeg => "jpg",
            ImageFile::Jp2 => "jp2",
            ImageFile::J2k => "j2k",
            ImageFile::Png => "png",
        }
    }
}

/// Something wrong with an extracted image: a code of
/// [`WarningCode`](crate::WarningCode), `short-image-data` or
/// `undecoded-mask`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageWarning {
    pub code: &'static str,
    pub message: String,
}

/// Options of [`Document::extract_image`].
#[derive(Debug, Clone)]
pub struct ExtractImageOptions {
    /// Give a PNG even where the stored file would do.
    pub png: bool,
    /// Most bytes the decoded pixels may take, at 4 a pixel.
    pub max_bytes: usize,
    /// Image decoders, as for rendering.
    pub codecs: Codecs,
}

impl Default for ExtractImageOptions {
    fn default() -> Self {
        ExtractImageOptions {
            png: false,
            max_bytes: crate::render::DEFAULT_MAX_RENDER_BYTES,
            codecs: Codecs::default(),
        }
    }
}

/// An image as a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedImage {
    pub format: ImageFile,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub warnings: Vec<ImageWarning>,
}

/// An embedded font's program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedFont {
    /// The font's name; empty when the program stream was asked for.
    pub name: String,
    /// `"pfb"`, `"ttf"`, `"otf"`, `"ttc"` or `"cff"`.
    pub ext: &'static str,
    pub data: Vec<u8>,
}

// ---- reading --------------------------------------------------------------

fn invalid(msg: impl Into<Box<str>>) -> Error {
    Error::new(ErrorKind::InvalidArgument, msg)
}

fn unsupported(msg: impl Into<Box<str>>) -> Error {
    Error::new(ErrorKind::Unsupported, msg)
}

/// An error without its object number and offset.
fn plain(e: &Error) -> Error {
    let out = Error::new(e.kind, e.message().to_owned());
    match e.code {
        Some(c) => out.with_code(c),
        None => out,
    }
}

/// Object `id`; a loop reads as null.
fn read(doc: &Document, id: ObjId) -> Result<&Object> {
    match doc.get(id) {
        Err(e) if e.code == Some(WarningCode::ReferenceCycle) => Ok(&NULL),
        other => other,
    }
}

/// The value `v` leads to, and the id of the object holding it.
fn follow<'a>(doc: &'a Document, v: Option<&'a Object>) -> Result<(&'a Object, Option<ObjId>)> {
    let mut v = v.unwrap_or(&NULL);
    let mut id = None;
    let mut n = 0usize;
    while let Object::Ref(r) = v {
        if n == MAX_REFS {
            return Ok((&NULL, None));
        }
        n = n.saturating_add(1);
        id = Some(*r);
        v = read(doc, *r)?;
    }
    Ok((v, id))
}

fn get<'a>(doc: &'a Document, v: Option<&'a Object>) -> Result<&'a Object> {
    Ok(follow(doc, v)?.0)
}

/// `dict[key]`, resolved.
fn key<'a>(doc: &'a Document, dict: &'a Dict, key: &[u8]) -> Result<&'a Object> {
    get(doc, dict.get(key))
}

/// A dictionary that is not a stream's.
fn dict_of(v: &Object) -> Option<&Dict> {
    match v {
        Object::Dict(d) => Some(d),
        _ => None,
    }
}

fn name_of(v: &Object) -> Option<&[u8]> {
    v.as_name()
}

/// A name as the JavaScript binding spells it: UTF-8 where valid, `#xx` for
/// `#`, whitespace, controls and (in invalid UTF-8) every byte past 0x7f.
fn name_text(b: &[u8]) -> String {
    let valid = std::str::from_utf8(b).is_ok();
    let mut out = String::with_capacity(b.len());
    let mut run = 0usize;
    for (i, x) in b.iter().enumerate() {
        if *x < 0x21 || *x == 0x7f || *x == b'#' || (*x > 0x7f && !valid) {
            out.push_str(&String::from_utf8_lossy(b.get(run..i).unwrap_or_default()));
            out.push_str(&format!("#{x:02X}"));
            run = i.saturating_add(1);
        }
    }
    out.push_str(&String::from_utf8_lossy(b.get(run..).unwrap_or_default()));
    out
}

fn name_string(v: &Object) -> Option<String> {
    name_of(v).map(name_text)
}

/// A size or count, as JavaScript reads one: a finite number that is not
/// negative, truncated.
fn count(v: &Object) -> Option<f64> {
    match v {
        // Larger integers are not numbers there.
        Object::Integer(i) => (0..=(1i64 << 53) - 1).contains(i).then_some(*i as f64),
        Object::Real(r) => (r.is_finite() && *r >= 0.0).then(|| r.trunc()),
        _ => None,
    }
}

fn number_is(v: &Object, want: f64) -> bool {
    crate::content::number(v) == Some(want)
}

/// The key as an array index, which JavaScript lists first.
fn index_key(k: &[u8]) -> Option<u32> {
    if k.is_empty()
        || (k.len() > 1 && k.first() == Some(&b'0'))
        || !k.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    std::str::from_utf8(k)
        .ok()?
        .parse()
        .ok()
        .filter(|n| *n < u32::MAX)
}

/// A dictionary's values in the order of a JavaScript object's: array
/// indices ascending, then the rest as written.
fn values(v: &Object) -> Vec<&Object> {
    let Some(d) = dict_of(v) else {
        return Vec::new();
    };
    let mut indexed: Vec<(u32, &Object)> = d
        .iter()
        .filter_map(|(k, v)| Some((index_key(k.as_bytes())?, v)))
        .collect();
    indexed.sort_by_key(|(n, _)| *n);
    let mut out: Vec<&Object> = indexed.into_iter().map(|(_, v)| v).collect();
    out.extend(
        d.iter()
            .filter(|(k, _)| index_key(k.as_bytes()).is_none())
            .map(|(_, v)| v),
    );
    out
}

/// The entries of `/Filter`, resolved.
fn filter_list<'a>(doc: &'a Document, dict: &'a Dict) -> Result<Vec<&'a Object>> {
    Ok(match key(doc, dict, b"Filter")? {
        Object::Null => Vec::new(),
        Object::Array(a) => a
            .iter()
            .map(|o| get(doc, Some(o)))
            .collect::<Result<Vec<_>>>()?,
        other => vec![other],
    })
}

/// The `/SMask`, or else the stream `/Mask`, with its key.
fn mask_stream<'a>(
    doc: &'a Document,
    dict: &'a Dict,
) -> Result<Option<(&'a Stream, ObjId, &'static [u8])>> {
    for k in [b"SMask".as_slice(), b"Mask".as_slice()] {
        if let (Object::Stream(s), Some(id)) = follow(doc, dict.get(k))? {
            return Ok(Some((s, id, k)));
        }
    }
    Ok(None)
}

// ---- listing --------------------------------------------------------------

/// Which object a node or a thing found is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Identity {
    /// An indirect object.
    Indirect(ObjId),
    /// A value written inside another: its address.
    Direct(usize),
}

fn identity(value: &Object, id: Option<ObjId>) -> Identity {
    match id {
        Some(id) => Identity::Indirect(id),
        None => Identity::Direct(std::ptr::from_ref(value) as usize),
    }
}

/// A resources dictionary or an `/Annots` array.
#[derive(Clone, Copy)]
struct Node<'a> {
    at: Identity,
    value: &'a Object,
}

#[derive(Clone, Copy)]
enum Item<'a> {
    Found(usize),
    Node(Node<'a>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FoundKey {
    Image(u32),
    Font(u32),
    Direct(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Seen {
    Found(usize),
    Node(Identity),
}

/// An image or font met on the walk.
struct Found<'a> {
    image: bool,
    id: Option<ObjId>,
    dict: &'a Dict,
    pages: Vec<usize>,
    listed: bool,
}

struct Walk<'a> {
    doc: &'a Document,
    found: Vec<Found<'a>>,
    keys: HashMap<FoundKey, usize>,
    /// What the resources lead to, in first-seen order.
    order: Vec<usize>,
    parts: HashMap<Identity, Rc<[Item<'a>]>>,
    closures: HashMap<Identity, Rc<[usize]>>,
    steps: usize,
}

fn is_font(doc: &Document, d: &Dict) -> Result<bool> {
    Ok(
        name_of(key(doc, d, b"Subtype")?).is_some_and(|n| FONT_TYPES.contains(&n))
            || name_of(key(doc, d, b"Type")?) == Some(b"Font"),
    )
}

impl<'a> Walk<'a> {
    fn step(&mut self) -> Result<()> {
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_STEPS {
            return Err(Error::limit(
                LimitKind::ObjectCount,
                "the pages lead to too many images and fonts to list at once; \
                 list one page at a time",
            ));
        }
        Ok(())
    }

    /// Note a node, if `v` leads to a dictionary.
    fn child(&self, out: &mut Vec<Item<'a>>, v: Option<&'a Object>) -> Result<()> {
        let (r, id) = follow(self.doc, v)?;
        if dict_of(r).is_some() {
            out.push(Item::Node(Node {
                at: identity(r, id),
                value: r,
            }));
        }
        Ok(())
    }

    fn item(
        &mut self,
        out: &mut Vec<Item<'a>>,
        image: bool,
        id: Option<ObjId>,
        value: &'a Object,
        dict: &'a Dict,
    ) {
        let k = match (id, image) {
            (Some(id), true) => FoundKey::Image(id.num),
            (Some(id), false) => FoundKey::Font(id.num),
            (None, _) => FoundKey::Direct(std::ptr::from_ref(value) as usize),
        };
        let found = &mut self.found;
        let at = *self.keys.entry(k).or_insert_with(|| {
            found.push(Found {
                image,
                id,
                dict,
                pages: Vec::new(),
                listed: false,
            });
            found.len().saturating_sub(1)
        });
        out.push(Item::Found(at));
    }

    fn font(&mut self, out: &mut Vec<Item<'a>>, v: Option<&'a Object>) -> Result<()> {
        let doc = self.doc;
        let (value, id) = follow(doc, v)?;
        let Some(d) = dict_of(value) else {
            return Ok(());
        };
        if !is_font(doc, d)? {
            return Ok(());
        }
        self.item(out, false, id, value, d);
        if name_of(key(doc, d, b"Subtype")?) == Some(b"Type3") {
            self.child(out, d.get(b"Resources"))?;
        }
        Ok(())
    }

    fn appearance(&self, out: &mut Vec<Item<'a>>, v: Option<&'a Object>) -> Result<()> {
        if let Object::Stream(s) = get(self.doc, v)? {
            self.child(out, s.dict.get(b"Resources"))?;
        }
        Ok(())
    }

    /// What a node holds, in order: things found and further nodes.
    fn expand(&mut self, node: Node<'a>) -> Result<Rc<[Item<'a>]>> {
        if let Some(p) = self.parts.get(&node.at) {
            return Ok(Rc::clone(p));
        }
        let doc = self.doc;
        let mut out = Vec::new();
        match node.value {
            Object::Array(annots) => {
                for a in annots {
                    let annot = get(doc, Some(a))?;
                    let Some(annot) = dict_of(annot) else {
                        continue;
                    };
                    let Some(ap) = dict_of(key(doc, annot, b"AP")?) else {
                        continue;
                    };
                    for k in [b"N".as_slice(), b"R", b"D"] {
                        let v = key(doc, ap, k)?;
                        if dict_of(v).is_some() {
                            for state in values(v) {
                                self.appearance(&mut out, Some(state))?;
                            }
                        } else {
                            self.appearance(&mut out, Some(v))?;
                        }
                    }
                }
            }
            Object::Dict(res) => {
                for v in values(key(doc, res, b"XObject")?) {
                    let (x, id) = follow(doc, Some(v))?;
                    let (Object::Stream(s), Some(id)) = (x, id) else {
                        continue;
                    };
                    match name_of(key(doc, &s.dict, b"Subtype")?) {
                        Some(b"Image") => self.item(&mut out, true, Some(id), x, &s.dict),
                        Some(b"Form") => self.child(&mut out, s.dict.get(b"Resources"))?,
                        _ => {}
                    }
                }
                for v in values(key(doc, res, b"Pattern")?) {
                    self.appearance(&mut out, Some(v))?;
                }
                for v in values(key(doc, res, b"Font")?) {
                    self.font(&mut out, Some(v))?;
                }
                for v in values(key(doc, res, b"ExtGState")?) {
                    let Some(gs) = dict_of(get(doc, Some(v))?) else {
                        continue;
                    };
                    if let Object::Array(f) = key(doc, gs, b"Font")? {
                        self.font(&mut out, f.first())?;
                    }
                    if let Some(mask) = dict_of(key(doc, gs, b"SMask")?) {
                        self.appearance(&mut out, mask.get(b"G"))?;
                    }
                }
            }
            _ => {}
        }
        let out: Rc<[Item<'a>]> = out.into();
        self.parts.insert(node.at, Rc::clone(&out));
        Ok(out)
    }

    /// Everything `root` leads to. A stack, not recursion: forms can nest
    /// thousands deep, and in circles.
    fn closure(&mut self, root: Node<'a>) -> Result<Rc<[usize]>> {
        if let Some(c) = self.closures.get(&root.at) {
            return Ok(Rc::clone(c));
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut stack = vec![Item::Node(root)];
        while let Some(x) = stack.pop() {
            self.step()?;
            let id = match x {
                Item::Found(f) => Seen::Found(f),
                Item::Node(n) => Seen::Node(n.at),
            };
            if !seen.insert(id) {
                continue;
            }
            match x {
                Item::Found(f) => out.push(f),
                Item::Node(n) => stack.extend(self.expand(n)?.iter().rev().copied()),
            }
        }
        let out: Rc<[usize]> = out.into();
        self.closures.insert(root.at, Rc::clone(&out));
        Ok(out)
    }

    fn add(&mut self, root: Node<'a>, page: Option<usize>) -> Result<()> {
        for &at in self.closure(root)?.iter() {
            self.step()?;
            let Some(f) = self.found.get_mut(at) else {
                continue;
            };
            if !f.listed {
                f.listed = true;
                self.order.push(at);
            }
            if let Some(page) = page
                && f.pages.last() != Some(&page)
            {
                f.pages.push(page);
            }
        }
        Ok(())
    }

    fn add_page(&mut self, index: usize, page: ObjId) -> Result<()> {
        let doc = self.doc;
        let Some(dict) = dict_of(follow_id(doc, page)?) else {
            return Ok(());
        };
        // /Resources is inherited through /Parent.
        let mut node = Some(dict);
        for _ in 0..MAX_PARENTS {
            let Some(n) = node else { break };
            let (res, id) = follow(doc, n.get(b"Resources"))?;
            if !matches!(res, Object::Null) {
                if dict_of(res).is_some() {
                    self.add(
                        Node {
                            at: identity(res, id),
                            value: res,
                        },
                        Some(index),
                    )?;
                }
                break;
            }
            node = dict_of(key(doc, n, b"Parent")?);
        }
        let (annots, id) = follow(doc, dict.get(b"Annots"))?;
        if let Object::Array(_) = annots {
            self.add(
                Node {
                    at: identity(annots, id),
                    value: annots,
                },
                Some(index),
            )?;
        }
        Ok(())
    }
}

/// The value object `id` leads to.
fn follow_id(doc: &Document, id: ObjId) -> Result<&Object> {
    get(doc, Some(read(doc, id)?))
}

/// The images and fonts the resources of page `page` (every page and the
/// AcroForm when `None`) lead to, in first-seen order.
fn walk<'a>(doc: &'a Document, page: Option<usize>) -> Result<Walk<'a>> {
    let tree = doc.page_tree()?;
    if page.is_some_and(|p| p >= tree.pages.len()) {
        return Err(invalid("page out of range"));
    }
    let mut w = Walk {
        doc,
        found: Vec::new(),
        keys: HashMap::new(),
        order: Vec::new(),
        parts: HashMap::new(),
        closures: HashMap::new(),
        steps: 0,
    };
    if let Some(index) = page {
        if let Some(p) = tree.pages.get(index) {
            w.add_page(index, p.id)?;
        }
    } else {
        for (index, p) in tree.pages.iter().enumerate() {
            w.add_page(index, p.id)?;
        }
        let catalog = get(doc, doc.trailer().get(b"Root"))?;
        let form = match dict_of(catalog) {
            Some(c) => key(doc, c, b"AcroForm")?,
            None => &NULL,
        };
        if let Some(form) = dict_of(form) {
            let (dr, id) = follow(doc, form.get(b"DR"))?;
            if dict_of(dr).is_some() {
                w.add(
                    Node {
                        at: identity(dr, id),
                        value: dr,
                    },
                    None,
                )?;
            }
        }
    }
    Ok(w)
}

/// What a font dictionary says about its font.
fn describe_font(doc: &Document, dict: &Dict) -> Result<FontEntry> {
    let mut font_type = name_string(key(doc, dict, b"Subtype")?).unwrap_or_default();
    let mut cid = dict;
    if font_type == "Type0"
        && let Object::Array(list) = key(doc, dict, b"DescendantFonts")?
        && let Some(first) = dict_of(get(doc, list.first())?)
    {
        cid = first;
        if let Some(t) = name_string(key(doc, first, b"Subtype")?) {
            font_type = t;
        }
    }
    let names = [
        key(doc, cid, b"BaseFont")?,
        key(doc, dict, b"BaseFont")?,
        key(doc, dict, b"Name")?,
    ];
    let full = names.iter().find_map(|n| name_of(n)).unwrap_or_default();
    // As `TextDecoder` reads it: a byte-order mark is dropped.
    let full = String::from_utf8_lossy(full.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(full));
    let subset = full
        .as_bytes()
        .split_first_chunk::<7>()
        .is_some_and(|(p, _)| {
            p.iter().take(6).all(u8::is_ascii_uppercase) && p.last() == Some(&b'+')
        });
    let (mut format, mut file) = (None, None);
    if let Some(descriptor) = dict_of(key(doc, cid, b"FontDescriptor")?) {
        for k in [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"] {
            let (Object::Stream(s), Some(id)) = follow(doc, descriptor.get(k))? else {
                continue;
            };
            file = Some(id);
            format = Some(match k {
                b"FontFile" => FontFormat::Pfb,
                b"FontFile2" => FontFormat::Ttf,
                _ if name_of(key(doc, &s.dict, b"Subtype")?) == Some(b"OpenType") => {
                    FontFormat::Otf
                }
                _ => FontFormat::Cff,
            });
            break;
        }
    }
    let name = if subset {
        full.get(7..).unwrap_or_default().to_owned()
    } else {
        full.into_owned()
    };
    Ok(FontEntry {
        id: None,
        name,
        subset,
        font_type,
        encoding: name_string(key(doc, dict, b"Encoding")?),
        format,
        file,
        pages: Vec::new(),
    })
}

// ---- images ---------------------------------------------------------------

/// `data` with the filters ahead of its image codec undone, or `None` when
/// that can't be done cleanly.
fn undo_filters(
    doc: &Document,
    filters: &[&Object],
    parms: &[&Object],
    data: &[u8],
) -> Result<Option<Vec<u8>>> {
    let mut dict = Dict::new();
    dict.insert(
        Name::from("Filter"),
        Object::Array(filters.iter().map(|f| (*f).clone()).collect()),
    );
    // Each entry resolved, as the renderer reads it.
    let mut list = Vec::with_capacity(filters.len());
    for i in 0..filters.len() {
        let p = get(doc, parms.get(i).copied())?;
        list.push(match dict_of(p) {
            Some(d) => Object::Dict(d.clone()),
            None => Object::Null,
        });
    }
    if list.iter().any(|p| !matches!(p, Object::Null)) {
        dict.insert(Name::from("DecodeParms"), Object::Array(list));
    }
    let limits = doc.limits();
    let cap = limits.max_stream_decoded.min(limits.max_total_decoded);
    let mut local = doc.local_diag();
    match crate::filters::decode(data, &dict, cap, 0, &mut local) {
        // Damaged data: the PNG path reports it.
        Ok(out) if local.counts().is_empty() => {
            if u64::try_from(out.len()).unwrap_or(u64::MAX) > cap {
                return Err(Error::limit(
                    LimitKind::StreamDecoded,
                    format!("stream decodes to more than {cap} bytes"),
                ));
            }
            Ok(Some(out))
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind == ErrorKind::Unsupported => Ok(None),
        Err(e) => Err(plain(&e)),
    }
}

/// What a JPEG's or a JPEG 2000 image's header says.
struct Frame {
    width: i64,
    height: i64,
    components: i64,
    /// A JP2 file, not a bare codestream.
    boxed: bool,
}

/// From a JPEG's frame header.
fn jpeg_frame(b: &[u8]) -> Option<Frame> {
    if !b.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut i = 2usize;
    while i.saturating_add(9) < b.len() {
        let w: &[u8; 10] = b.get(i..)?.first_chunk()?;
        let [ff, marker, l0, l1, _, h0, h1, w0, w1, n] = *w;
        if ff != 0xff {
            return None;
        }
        match marker {
            0xff => i = i.saturating_add(1),
            0x01 | 0xd0..=0xd9 => i = i.saturating_add(2),
            0xda => return None,
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Some(Frame {
                    width: i64::from(u16::from_be_bytes([w0, w1])),
                    height: i64::from(u16::from_be_bytes([h0, h1])),
                    components: i64::from(n),
                    boxed: false,
                });
            }
            _ => i = i.saturating_add(2 + usize::from(u16::from_be_bytes([l0, l1]))),
        }
    }
    None
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*b.get(at..)?.first_chunk()?))
}

/// From the size marker of JPEG 2000 data.
fn jpx_frame(b: &[u8]) -> Option<Frame> {
    let mut i = 0usize;
    let boxed = b.starts_with(&[0, 0, 0, 0x0c, 0x6a, 0x50, 0x20, 0x20]);
    if boxed {
        // Boxes up to the codestream's, "jp2c".
        loop {
            if i.saturating_add(16) > b.len() {
                return None;
            }
            let size = be32(b, i)?;
            let head = if size == 1 { 16 } else { 8 };
            if be32(b, i.saturating_add(4))? == 0x6a70_3263 {
                i = i.saturating_add(head);
                break;
            }
            let length = if size == 1 {
                u64::from(be32(b, i.saturating_add(8))?) << 32
                    | u64::from(be32(b, i.saturating_add(12))?)
            } else {
                u64::from(size)
            };
            // 0 is "to the end of the file".
            if length < head as u64 {
                return None;
            }
            i = i.saturating_add(usize::try_from(length).unwrap_or(usize::MAX));
        }
    }
    if i.saturating_add(42) > b.len() || be32(b, i)? != 0xff4f_ff51 {
        return None;
    }
    let at = |n: usize| be32(b, i.saturating_add(n)).map(i64::from);
    Some(Frame {
        width: at(8)?.saturating_sub(at(16)?),
        height: at(12)?.saturating_sub(at(20)?),
        components: i64::from(u16::from_be_bytes(
            *b.get(i.saturating_add(40)..)?.first_chunk()?,
        )),
        boxed,
    })
}

/// The components of an image's colour space, as far as a stored file can
/// stand for it.
enum FileSpace {
    /// No `/ColorSpace`.
    Absent,
    Unusable,
    Components(f64),
}

fn file_space<'a>(doc: &'a Document, value: Option<&'a Object>) -> Result<FileSpace> {
    let space = get(doc, value)?;
    if matches!(space, Object::Null) {
        return Ok(FileSpace::Absent);
    }
    let family = match space {
        Object::Array(a) => name_of(get(doc, a.first())?),
        other => name_of(other),
    };
    Ok(match (family, space) {
        (Some(b"DeviceGray"), _) => FileSpace::Components(1.0),
        (Some(b"DeviceRGB"), _) => FileSpace::Components(3.0),
        (Some(b"ICCBased"), Object::Array(a)) => match get(doc, a.get(1))? {
            Object::Stream(profile) => match count(key(doc, &profile.dict, b"N")?) {
                Some(n) => FileSpace::Components(n),
                None => FileSpace::Unusable,
            },
            _ => FileSpace::Unusable,
        },
        _ => FileSpace::Unusable,
    })
}

/// An image's data as its codec takes it, with what its header says.
struct CodecFile<'a> {
    jpx: bool,
    data: Vec<u8>,
    parms: Vec<&'a Object>,
    frame: Frame,
}

/// `None` when the image isn't a readable JPEG or JPEG 2000 image.
fn codec_file<'a>(doc: &'a Document, stream: &'a Stream) -> Result<Option<CodecFile<'a>>> {
    let filters = filter_list(doc, &stream.dict)?;
    let jpx = match filters.last().and_then(|f| name_of(f)) {
        Some(b"DCTDecode") => false,
        Some(b"JPXDecode") => true,
        _ => return Ok(None),
    };
    let parms: Vec<&Object> = match key(doc, &stream.dict, b"DecodeParms")? {
        Object::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut data = doc.raw(stream)?.to_vec();
    if let [ahead @ .., _] = filters.as_slice()
        && !ahead.is_empty()
    {
        match undo_filters(doc, ahead, &parms, &data)? {
            Some(out) => data = out,
            None => return Ok(None),
        }
    }
    let frame = if jpx {
        jpx_frame(&data)
    } else {
        jpeg_frame(&data)
    };
    Ok(frame.map(|frame| CodecFile {
        jpx,
        data,
        parms,
        frame,
    }))
}

/// The image as the file stored in the PDF, when that alone shows it.
fn stored_file(
    doc: &Document,
    dict: &Dict,
    file: &CodecFile<'_>,
    codecs: &Codecs,
) -> Result<Option<ExtractedImage>> {
    if !matches!(key(doc, dict, b"SMask")?, Object::Null)
        || !matches!(key(doc, dict, b"Mask")?, Object::Null)
        || matches!(key(doc, dict, b"ImageMask")?, Object::Bool(true))
    {
        return Ok(None);
    }
    let space = match file_space(doc, dict.get(b"ColorSpace"))? {
        FileSpace::Unusable => return Ok(None),
        FileSpace::Absent => None,
        FileSpace::Components(n) => Some(n),
    };
    // A PDF ignores alpha in JPEG 2000 data unless /SMaskInData says
    // otherwise.
    let alpha = file.jpx && {
        let v = key(doc, dict, b"SMaskInData")?;
        !(matches!(v, Object::Null) || number_is(v, 0.0))
    };
    let colours = file.frame.components.saturating_sub(i64::from(alpha));
    if (colours != 1 && colours != 3) || space.is_some_and(|s| s != colours as f64) {
        return Ok(None);
    }
    let out = |format: ImageFile| ExtractedImage {
        format,
        width: size_u32(file.frame.width),
        height: size_u32(file.frame.height),
        data: file.data.clone(),
        warnings: Vec::new(),
    };
    if file.jpx {
        return Ok(Some(out(if file.frame.boxed {
            ImageFile::Jp2
        } else {
            ImageFile::J2k
        })));
    }
    for p in &file.parms {
        if dict_of(get(doc, Some(p))?).is_some_and(|d| d.get(b"ColorTransform").is_some()) {
            return Ok(None);
        }
    }
    match key(doc, dict, b"Decode")? {
        Object::Null => {}
        Object::Array(a) if i64::try_from(a.len()) == Ok(colours.saturating_mul(2)) => {
            for (i, v) in a.iter().enumerate() {
                if !number_is(get(doc, Some(v))?, (i % 2) as f64) {
                    return Ok(None);
                }
            }
        }
        _ => return Ok(None),
    }
    // A PDF ignores EXIF orientation; other viewers would turn the picture.
    Ok(crate::image_info_with(&file.data, codecs)
        .ok()
        .filter(|i| i.format == crate::ImageFormat::Jpeg && i.orientation == 1)
        .map(|_| out(ImageFile::Jpeg)))
}

fn size_u32(v: i64) -> u32 {
    u32::try_from(v.max(0)).unwrap_or(u32::MAX)
}

/// Bytes of samples the image's dictionary calls for; 0 when unknown.
#[allow(clippy::arithmetic_side_effects)]
fn sample_bytes(doc: &Document, dict: &Dict) -> Result<f64> {
    let space = key(doc, dict, b"ColorSpace")?;
    let (first, second) = match space {
        Object::Array(a) => (a.first(), a.get(1)),
        other => (Some(other), None),
    };
    let family = name_of(get(doc, first)?);
    let mut n = match family {
        Some(b"DeviceGray" | b"CalGray" | b"Indexed" | b"Separation") => 1.0,
        Some(b"DeviceRGB" | b"CalRGB" | b"Lab") => 3.0,
        Some(b"DeviceCMYK") => 4.0,
        _ => 0.0,
    };
    if family == Some(b"ICCBased") {
        n = match file_space(doc, Some(space))? {
            FileSpace::Components(n) => n,
            _ => 0.0,
        };
    }
    if family == Some(b"DeviceN") {
        n = match get(doc, second)? {
            Object::Array(names) => names.len() as f64,
            _ => 0.0,
        };
    }
    let mut bits = count(key(doc, dict, b"BitsPerComponent")?).unwrap_or(0.0);
    if matches!(key(doc, dict, b"ImageMask")?, Object::Bool(true)) {
        (n, bits) = (1.0, 1.0);
    }
    let width = count(key(doc, dict, b"Width")?).unwrap_or(0.0);
    let height = count(key(doc, dict, b"Height")?).unwrap_or(0.0);
    Ok((width * n * bits / 8.0).ceil() * height)
}

/// Every object an image dictionary leads to, loaded, so that what reading
/// them warns of is logged before the decode begins.
fn reachable<'a>(doc: &'a Document, image: &'a Dict) -> Result<Vec<(ObjId, &'a Object)>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    // Each value with whether it is an image's dictionary entry.
    let mut stack: Vec<(&Object, bool)> = Vec::new();
    let push = |stack: &mut Vec<(&'a Object, bool)>, d: &'a Dict, image: bool| {
        for (k, v) in d.iter() {
            if !image || IMAGE_KEYS.contains(&k.as_bytes()) {
                let mask = matches!(k.as_bytes(), b"SMask" | b"Mask");
                stack.push((v, image && mask));
            }
        }
    };
    push(&mut stack, image, true);
    while let Some((v, image)) = stack.pop() {
        match v {
            Object::Ref(id) => {
                if seen.insert(*id) {
                    let o = read(doc, *id)?;
                    out.push((*id, o));
                    stack.push((o, image));
                }
            }
            Object::Array(a) => stack.extend(a.iter().map(|v| (v, false))),
            Object::Dict(d) => push(&mut stack, d, image),
            Object::Stream(s) => push(&mut stack, &s.dict, image),
            _ => {}
        }
    }
    Ok(out)
}

/// A document holding copies of `objects` under their own numbers, under
/// `doc`'s limits, without its output intent: device colours are converted
/// as they are in the JavaScript binding, which draws the image on a
/// document of its own.
fn without_intent(doc: &Document, objects: &[(ObjId, &Object)]) -> Result<Document> {
    let mut out = Document::empty(OpenOptions {
        strict: doc.is_strict(),
        limits: doc.limits().clone(),
        ..OpenOptions::default()
    });
    for (id, o) in objects {
        let copy = match o {
            Object::Stream(s) => Object::Stream(Box::new(own_stream(doc, s, s.dict.clone())?)),
            other => (*other).clone(),
        };
        out.set(*id, copy);
    }
    Ok(out)
}

/// `s` with the dictionary `dict`, holding its own data.
fn own_stream(doc: &Document, s: &Stream, dict: Dict) -> Result<Stream> {
    Ok(Stream {
        dict,
        data: StreamData::Owned {
            bytes: doc.raw(s)?.to_vec(),
            encoded: true,
        },
    })
}

/// A stream's decoded data as an operation of its own; `None` when a filter
/// isn't supported.
fn decoded(doc: &Document, s: &Stream) -> Result<Option<Vec<u8>>> {
    match doc.decoded_alone(s) {
        Ok(out) => Ok(Some(out)),
        Err(e) if e.kind == ErrorKind::Unsupported && e.code.is_none() => Ok(None),
        Err(e) => Err(plain(&e)),
    }
}

/// The warnings `doc` has logged since `before` and `counts` were taken.
fn new_warnings(
    doc: &Document,
    before: usize,
    counts: &std::collections::BTreeMap<WarningCode, usize>,
) -> Vec<ImageWarning> {
    let all = doc.warnings();
    let new = all.get(before..).unwrap_or_default();
    let mut out: Vec<&Warning> = new.iter().collect();
    // Past the log's cap for a code, only its count grows.
    for (code, n) in doc.warning_counts() {
        if n > counts.get(&code).copied().unwrap_or(0) && !new.iter().any(|w| w.code == code) {
            out.extend(all.iter().rev().find(|w| w.code == code));
        }
    }
    out.into_iter()
        // Said of the source's references, whenever one is read.
        .filter(|w| w.code != WarningCode::GenerationMismatch)
        .map(|w| ImageWarning {
            code: w.code.as_str(),
            message: w.msg.to_string(),
        })
        .collect()
}

/// The image drawn as the renderer decodes it: its samples, unresampled.
/// `file` is its [`codec_file`].
fn png_image(
    doc: &Document,
    id: ObjId,
    stream: &Stream,
    file: Option<&CodecFile<'_>>,
    opts: &ExtractImageOptions,
) -> Result<ExtractedImage> {
    let dict = &stream.dict;
    let filter = filter_list(doc, dict)?.last().and_then(|f| name_of(f));
    let declared = (
        count(key(doc, dict, b"Width")?),
        count(key(doc, dict, b"Height")?),
    );
    let (Some(dw), Some(dh)) = declared else {
        return Err(unsupported(
            "can't decode this image: its /Width or /Height is missing or zero",
        ));
    };
    if dw == 0.0 || dh == 0.0 {
        return Err(unsupported(
            "can't decode this image: its /Width or /Height is missing or zero",
        ));
    }
    if let Some(space) = name_of(key(doc, dict, b"ColorSpace")?)
        && !SPACE_NAMES.contains(&space)
    {
        return Err(unsupported(format!(
            "can't decode this image: its colour space /{} is only a name in some page's resources",
            name_text(space)
        )));
    }
    // JPEG and JPEG 2000 data has its own size, whatever the dictionary says.
    let own = |v: Option<i64>, declared: f64| match v {
        Some(v) if v != 0 => v as f64,
        _ => declared,
    };
    let width = own(file.map(|f| f.frame.width), dw);
    let height = own(file.map(|f| f.frame.height), dh);
    let stencil = matches!(key(doc, dict, b"ImageMask")?, Object::Bool(true));
    let mask = if stencil {
        None
    } else {
        mask_stream(doc, dict)?
    };
    let (mut w, mut h) = (width.max(dw), height.max(dh));
    if let Some((m, ..)) = mask {
        w = w.max(count(key(doc, &m.dict, b"Width")?).unwrap_or(0.0));
        h = h.max(count(key(doc, &m.dict, b"Height")?).unwrap_or(0.0));
    }
    if w * h > MAX_PIXELS {
        return Err(unsupported(format!(
            "can't decode this {w}×{h} image: it has over 268 million pixels"
        )));
    }
    // The renderer would halve it until it fits.
    let need = w * h * 4.0;
    if need > opts.max_bytes as f64 {
        return Err(invalid(format!(
            "this {w}×{h} image needs a max_bytes of at least {need}"
        )));
    }

    // The dictionary as it is drawn.
    let mut drawn = dict.clone();
    if stencil {
        // As a gray image it comes out black where it paints.
        for k in [
            b"ImageMask".as_slice(),
            b"SMask",
            b"Mask",
            b"SMaskInData",
            b"Matte",
        ] {
            drawn.remove(k);
        }
        drawn.insert(
            Name::from("ColorSpace"),
            Object::Name(Name::from("DeviceGray")),
        );
        drawn.insert(Name::from("BitsPerComponent"), Object::Integer(1));
    }
    // An image that is its own mask has none.
    for k in [b"SMask".as_slice(), b"Mask"] {
        if follow(doc, drawn.get(k))?.1 == Some(id) {
            drawn.remove(k);
        }
    }

    let objects = reachable(doc, &drawn)?;
    let own_doc;
    let own_image;
    let (on, image) = if doc.output_profile().is_some() {
        own_doc = without_intent(doc, &objects)?;
        own_image = own_stream(doc, stream, drawn.clone())?;
        (&own_doc, &own_image)
    } else {
        (doc, stream)
    };

    let (logged, counts) = (on.warnings().len(), on.warning_counts());
    let png = on.image_png(image, &drawn, opts.max_bytes, &opts.codecs);
    let Some((pw, ph, data)) = png else {
        // The renderer doesn't say why it left something out: decoding it
        // directly tells a limit, or strict mode's refusal of damaged data,
        // apart.
        decoded(on, image)?;
        let filter = filter.map_or_else(|| "unfiltered".to_owned(), name_text);
        return Err(unsupported(format!("can't decode this {filter} image")));
    };
    if f64::from(pw) < width || f64::from(ph) < height {
        return Err(unsupported(format!(
            "can't extract this image at its {width}×{height} size: it decodes to {pw}×{ph}"
        )));
    }
    let mut warnings = new_warnings(on, logged, &counts);
    if filter.is_none_or(|f| DATA_FILTERS.contains(&f)) {
        let need = sample_bytes(doc, dict)?;
        let have = decoded(on, image)?.map_or(need, |d| d.len() as f64);
        if have < need {
            warnings.push(ImageWarning {
                code: "short-image-data",
                message: format!(
                    "the image has {have} of its {need} bytes; the rest reads as zeros"
                ),
            });
        }
    }
    // The renderer draws the image opaque when it can't use the mask. An
    // opaque PNG (colour type 0 or 2) can also come from a mask that is
    // opaque throughout, so ask whether it decodes.
    if mask.is_some() && data.get(25).is_some_and(|t| *t < 4) {
        let used = mask_stream(on, &drawn)?;
        let decodes = used.is_some_and(|(m, _, k)| on.mask_decodes(m, k == b"Mask", &opts.codecs));
        if !decodes {
            if let Some((m, ..)) = used {
                decoded(on, m)?;
            }
            warnings.push(ImageWarning {
                code: "undecoded-mask",
                message: "the image's mask couldn't be decoded and was left out".to_owned(),
            });
        }
    }
    Ok(ExtractedImage {
        format: ImageFile::Png,
        width: pw,
        height: ph,
        data,
        warnings,
    })
}

// ---- fonts ----------------------------------------------------------------

/// A Type 1 program as a PFB file: its clear text, its eexec data in
/// binary, and the zeros that end it, each in a marked segment.
fn pfb(data: &[u8]) -> Vec<u8> {
    let space = |c: u8| matches!(c, b' ' | b'\n' | b'\r' | b'\t');
    let mut segments: Vec<(u8, std::borrow::Cow<'_, [u8]>)> = Vec::new();
    match data.windows(5).position(|w| w == b"eexec") {
        None => segments.push((1, data.into())),
        Some(eexec) => {
            let mut start = eexec.saturating_add(5);
            while data.get(start).is_some_and(|c| space(*c)) {
                start = start.saturating_add(1);
            }
            let end = trailer_start(data, start);
            let mut body: std::borrow::Cow<'_, [u8]> =
                data.get(start..end).unwrap_or_default().into();
            let mut kind = 2;
            // Binary eexec has a non-hex byte among its first four.
            if data
                .get(start..)
                .and_then(<[u8]>::first_chunk::<4>)
                .is_some_and(|c| c.iter().all(u8::is_ascii_hexdigit))
            {
                let digits: Option<Vec<u8>> = body
                    .iter()
                    .filter(|c| !matches!(c, 0 | b'\t' | b'\n' | 12 | b'\r' | b' '))
                    .map(|c| char::from(*c).to_digit(16).map(|d| d as u8))
                    .collect();
                match digits {
                    Some(d) => {
                        body = d
                            .chunks(2)
                            .map(|p| match p {
                                [a, b] => a << 4 | b,
                                // An odd digit is followed by 0.
                                _ => p.first().copied().unwrap_or(0) << 4,
                            })
                            .collect::<Vec<u8>>()
                            .into();
                    }
                    None => kind = 1,
                }
            }
            segments.push((1, data.get(..start).unwrap_or(data).into()));
            segments.push((kind, body));
            if end < data.len() {
                // Files pad the end with stray zeros, which some font
                // readers refuse.
                let mark = last_cleartomark(data).map_or(0, |at| at.saturating_add(11));
                let mut stop = data.len();
                while stop > mark
                    && data
                        .get(stop.saturating_sub(1))
                        .is_some_and(|c| matches!(c, 0 | b'0' | 9..=13 | 32 | 0xa0))
                {
                    stop = stop.saturating_sub(1);
                }
                segments.push((1, data.get(end..stop).unwrap_or_default().into()));
            }
        }
    }
    let mut out = Vec::new();
    for (kind, bytes) in &segments {
        out.extend_from_slice(&[0x80, *kind]);
        out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    out.extend_from_slice(&[0x80, 3]);
    out
}

fn last_cleartomark(data: &[u8]) -> Option<usize> {
    data.windows(11).rposition(|w| w == b"cleartomark")
}

/// Where the 512 zeros and `cleartomark` after the eexec data begin, or the
/// data's length. `/Length1` and `/Length2` are often wrong, so they aren't
/// used.
fn trailer_start(data: &[u8], from: usize) -> usize {
    let Some(mut at) = last_cleartomark(data).filter(|at| *at >= from) else {
        return data.len();
    };
    let mut zeros = 0usize;
    // Stop at 512: earlier '0' bytes belong to the encrypted data.
    while at > from && zeros < 512 {
        match data.get(at.saturating_sub(1)) {
            Some(b'0') => zeros = zeros.saturating_add(1),
            Some(b' ' | b'\n' | b'\r' | b'\t') => {}
            _ => break,
        }
        at = at.saturating_sub(1);
    }
    if zeros > 0 { at } else { data.len() }
}

// ---- calls ----------------------------------------------------------------

impl Document {
    /// The image XObjects the resources of page `page` (0-based) lead to,
    /// or of every page and the AcroForm's `/DR` when `None`, in the order
    /// first met. Nothing is read from page content, so an image that
    /// nothing draws is listed and an inline image isn't.
    ///
    /// Fails with a limit error when the pages lead to too many to list at
    /// once; one page at a time still lists.
    pub fn images(&self, page: Option<usize>) -> Result<Vec<ImageEntry>> {
        let _op = self.operation();
        let mut w = walk(self, page)?;
        let mut out = Vec::new();
        for &at in &w.order {
            let Some(f) = w.found.get_mut(at) else {
                continue;
            };
            if !f.image {
                continue;
            }
            let (Some(id), d) = (f.id, f.dict) else {
                continue;
            };
            let width = count(key(self, d, b"Width")?);
            let height = count(key(self, d, b"Height")?);
            let (Some(width), Some(height)) = (width, height) else {
                continue;
            };
            let space = match key(self, d, b"ColorSpace")? {
                Object::Array(a) => get(self, a.first())?,
                other => other,
            };
            let mask = match mask_stream(self, d)? {
                Some((s, id, _)) if name_of(key(self, &s.dict, b"Subtype")?) == Some(b"Image") => {
                    Some(id)
                }
                _ => None,
            };
            out.push(ImageEntry {
                id,
                width: width as u64,
                height: height as u64,
                bits_per_component: count(key(self, d, b"BitsPerComponent")?).map(|v| v as u32),
                color_space: name_string(space),
                filter: filter_list(self, d)?.last().and_then(|f| name_string(f)),
                stencil: matches!(key(self, d, b"ImageMask")?, Object::Bool(true)),
                mask,
                pages: std::mem::take(&mut f.pages),
            });
        }
        Ok(out)
    }

    /// The fonts the resources of page `page` (0-based) lead to, or of
    /// every page and the AcroForm's `/DR` when `None`, in the order first
    /// met. Limits are as [`Document::images`]'.
    pub fn fonts(&self, page: Option<usize>) -> Result<Vec<FontEntry>> {
        let _op = self.operation();
        let mut w = walk(self, page)?;
        let mut out = Vec::new();
        for &at in &w.order {
            let Some(f) = w.found.get_mut(at) else {
                continue;
            };
            if f.image {
                continue;
            }
            let mut entry = describe_font(self, f.dict)?;
            entry.id = f.id;
            entry.pages = std::mem::take(&mut f.pages);
            out.push(entry);
        }
        Ok(out)
    }

    /// Image XObject `id` as a file: the stored JPEG or JPEG 2000 data when
    /// that alone shows the picture, else a PNG of its samples, with a soft
    /// or explicit mask as alpha and a stencil black where it paints.
    ///
    /// An image that can't be decoded, has more than 268 million pixels or
    /// only names its colour space is refused, and so is one over
    /// `max_bytes`, which is never scaled down.
    pub fn extract_image(&self, id: ObjId, opts: &ExtractImageOptions) -> Result<ExtractedImage> {
        if opts.max_bytes == 0 {
            return Err(invalid(
                "max_bytes must be a whole number of bytes, 1–4294967295",
            ));
        }
        let (value, at) = follow(self, Some(read(self, id)?))?;
        let at = at.unwrap_or(id);
        let not_image = || {
            invalid(format!(
                "{} {} R is not an image XObject",
                id.num, id.generation
            ))
        };
        let Object::Stream(stream) = value else {
            return Err(not_image());
        };
        if name_of(key(self, &stream.dict, b"Subtype")?) != Some(b"Image") {
            return Err(not_image());
        }
        let file = {
            let _op = self.operation();
            codec_file(self, stream)?
        };
        if !opts.png
            && let Some(f) = &file
            && let Some(out) = stored_file(self, &stream.dict, f, &opts.codecs)?
        {
            return Ok(out);
        }
        png_image(self, at, stream, file.as_ref(), opts)
    }

    /// The program of an embedded font: `id` is a font dictionary, or a
    /// font program stream (an entry's `file`), which is the way to a font
    /// written directly in the resources. The name is then empty and the
    /// kind goes by the data, else the stream's `/Subtype`, else `/Length2`
    /// (Type 1), `/Length1` (TrueType) or CFF.
    ///
    /// Type 1 programs are returned as PFB files.
    pub fn extract_font(&self, id: ObjId) -> Result<ExtractedFont> {
        let _op = self.operation();
        let value = read(self, id)?;
        let (value, at) = follow(self, Some(value))?;
        let not_font = || invalid(format!("{} {} R is not a font", id.num, id.generation));
        let (name, format, file) = match value {
            Object::Dict(d) if is_font(self, d)? => {
                let e = describe_font(self, d)?;
                (e.name, e.format, e.file)
            }
            Object::Stream(s) => {
                let subtype = name_of(key(self, &s.dict, b"Subtype")?);
                if matches!(subtype, Some(b"Image" | b"Form")) {
                    return Err(not_font());
                }
                let format = match subtype {
                    Some(b"OpenType") => FontFormat::Otf,
                    Some(b"Type1C" | b"CIDFontType0C") => FontFormat::Cff,
                    _ if s.dict.get(b"Length2").is_some() => FontFormat::Pfb,
                    _ if s.dict.get(b"Length1").is_some() => FontFormat::Ttf,
                    _ => FontFormat::Cff,
                };
                (String::new(), Some(format), Some(at.unwrap_or(id)))
            }
            _ => return Err(not_font()),
        };
        let Some(file) = file else {
            return Err(unsupported(format!(
                "font \"{name}\" is not embedded in this PDF"
            )));
        };
        let Object::Stream(s) = self.get(file)? else {
            return Err(invalid("not a stream"));
        };
        let mut data = self.decoded_alone(s)?;
        if data.is_empty() {
            return Err(unsupported(format!(
                "font \"{name}\" has no readable font program"
            )));
        }
        let format = format.unwrap_or(FontFormat::Cff);
        let ext = match data.as_slice() {
            [0, 1, 0, 0, ..] | [0x74, 0x72, 0x75, 0x65, ..] => "ttf",
            [0x4f, 0x54, 0x54, 0x4f, ..] => "otf",
            [0x74, 0x74, 0x63, 0x66, ..] => "ttc",
            [0x80, 0x01, ..] => "pfb",
            d if d.starts_with(b"%!") || format == FontFormat::Pfb => {
                data = pfb(&data);
                "pfb"
            }
            [1, 0, 4, ..] if matches!(format, FontFormat::Cff | FontFormat::Otf) => "cff",
            _ => format.as_str(),
        };
        Ok(ExtractedFont { name, ext, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_spelt_as_in_javascript() {
        assert_eq!(name_text(b"DeviceRGB"), "DeviceRGB");
        assert_eq!(name_text(b"a b#\x7f"), "a#20b#23#7F");
        assert_eq!(name_text("é".as_bytes()), "é");
        assert_eq!(name_text(b"\xe9x"), "#E9x");
    }

    #[test]
    fn array_indices_come_first() {
        let mut d = Dict::new();
        for (i, k) in ["b", "10", "02", "2", "a"].into_iter().enumerate() {
            d.insert(Name::from(k), Object::Integer(i as i64));
        }
        let d = Object::Dict(d);
        let got: Vec<i64> = values(&d).iter().filter_map(|v| v.as_integer()).collect();
        assert_eq!(got, [3, 1, 0, 2, 4]);
    }
}
