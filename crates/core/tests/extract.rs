//! Listing and extracting images and fonts (D296): the cases of the
//! JavaScript binding's tests.

#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::float_cmp,
    clippy::type_complexity
)]

use quire_pdf::{
    Codecs, Dict, Document, ErrorKind, ExtractImageOptions, ExtractedImage, FontFormat, ImageFile,
    Limits, Name, ObjId, Object, OpenOptions, PdfString, PixelFormat, RenderOptions, Stream,
    StreamData,
};

fn name(s: &str) -> Object {
    Object::Name(Name::from(s))
}

fn int(v: i64) -> Object {
    Object::Integer(v)
}

fn array(v: &[Object]) -> Object {
    Object::Array(v.to_vec())
}

fn ints(v: &[i64]) -> Object {
    Object::Array(v.iter().map(|v| int(*v)).collect())
}

fn string(b: &[u8]) -> Object {
    Object::String(PdfString {
        bytes: b.to_vec(),
        hex: false,
    })
}

fn dict(entries: &[(&str, Object)]) -> Dict {
    let mut d = Dict::new();
    for (k, v) in entries {
        d.insert(Name::from(*k), v.clone());
    }
    d
}

fn obj(entries: &[(&str, Object)]) -> Object {
    Object::Dict(dict(entries))
}

fn add(doc: &mut Document, o: Object) -> ObjId {
    doc.add(o).unwrap()
}

/// A stream object of `bytes`, which are still encoded when the dictionary
/// names a filter.
fn stream_of(d: Dict, bytes: &[u8]) -> Object {
    let encoded = d.get(b"Filter").is_some();
    Object::Stream(Box::new(Stream {
        dict: d,
        data: StreamData::Owned {
            bytes: bytes.to_vec(),
            encoded,
        },
    }))
}

fn stream(doc: &mut Document, d: &[(&str, Object)], bytes: &[u8]) -> ObjId {
    add(doc, stream_of(dict(d), bytes))
}

/// A document of `pages` blank 100 × 100 pages.
fn blank(pages: usize) -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    for i in 0..pages {
        doc.insert_blank_page(i, Some((100.0, 100.0))).unwrap();
    }
    doc
}

fn page_id(doc: &Document, page: usize) -> ObjId {
    doc.page_tree().unwrap().pages[page].id
}

fn dict_at(doc: &Document, id: ObjId) -> Dict {
    doc.get(id).unwrap().as_dict().unwrap().clone()
}

/// Merge `entries` into page `page`'s dictionary.
fn patch(doc: &mut Document, page: usize, entries: &[(&str, Object)]) {
    let id = page_id(doc, page);
    let mut d = dict_at(doc, id);
    for (k, v) in entries {
        d.insert(Name::from(*k), v.clone());
    }
    doc.set(id, Object::Dict(d));
}

fn resources(doc: &mut Document, xobjects: &[(&str, ObjId)]) {
    let x: Vec<(&str, Object)> = xobjects
        .iter()
        .map(|(k, v)| (*k, Object::Ref(*v)))
        .collect();
    patch(doc, 0, &[("Resources", obj(&[("XObject", obj(&x))]))]);
}

/// An image XObject of 8-bit gray samples unless `extra` says otherwise; a
/// `Null` in `extra` removes the key.
fn image(doc: &mut Document, w: i64, h: i64, data: &[u8], extra: &[(&str, Object)]) -> ObjId {
    let mut d = dict(&[
        ("Type", name("XObject")),
        ("Subtype", name("Image")),
        ("Width", int(w)),
        ("Height", int(h)),
        ("BitsPerComponent", int(8)),
        ("ColorSpace", name("DeviceGray")),
    ]);
    for (k, v) in extra {
        if *v == Object::Null {
            d.remove(k.as_bytes());
        } else {
            d.insert(Name::from(*k), v.clone());
        }
    }
    add(doc, stream_of(d, data))
}

fn rgb() -> (&'static str, Object) {
    ("ColorSpace", name("DeviceRGB"))
}

/// A 1-bit stencil mask.
fn stencil(doc: &mut Document, w: i64, data: &[u8], extra: &[(&str, Object)]) -> ObjId {
    let mut all = vec![
        ("ImageMask", Object::Bool(true)),
        ("BitsPerComponent", int(1)),
        ("ColorSpace", Object::Null),
    ];
    all.extend_from_slice(extra);
    image(doc, w, 1, data, &all)
}

fn form(doc: &mut Document, resources: Object) -> ObjId {
    stream(
        doc,
        &[
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            ("BBox", ints(&[0, 0, 1, 1])),
            ("Resources", resources),
        ],
        b"q Q",
    )
}

fn x_one(id: ObjId) -> Object {
    obj(&[("XObject", obj(&[("I", Object::Ref(id))]))])
}

fn extract(doc: &Document, id: ObjId) -> ExtractedImage {
    doc.extract_image(id, &ExtractImageOptions::default())
        .unwrap()
}

fn png_options() -> ExtractImageOptions {
    ExtractImageOptions {
        png: true,
        ..ExtractImageOptions::default()
    }
}

fn codes(doc: &Document, id: ObjId) -> Vec<&'static str> {
    extract(doc, id).warnings.iter().map(|w| w.code).collect()
}

/// The message of the error of kind `kind` that extracting `id` gives.
fn refused(doc: &Document, id: ObjId, kind: ErrorKind, opts: &ExtractImageOptions) -> String {
    let e = doc.extract_image(id, opts).unwrap_err();
    assert_eq!(e.kind, kind, "{e}");
    e.message().to_owned()
}

/// The colour type, channels and samples of an 8-bit PNG.
struct Png {
    width: u32,
    height: u32,
    kind: u8,
    channels: usize,
    flat: Vec<u8>,
}

impl Png {
    fn pixels(&self) -> Vec<&[u8]> {
        self.flat.chunks(self.channels).collect()
    }
}

fn read_png(png: &[u8]) -> Png {
    let be = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    let (width, height, kind) = (be(16), be(20), png[25]);
    assert_eq!(png[24], 8);
    let channels = match kind {
        0 => 1,
        2 => 3,
        4 => 2,
        _ => 4,
    };
    let mut idat = Vec::new();
    let mut at = 8;
    while at < png.len() {
        let len = be(at) as usize;
        if &png[at + 4..at + 8] == b"IDAT" {
            idat.extend_from_slice(&png[at + 8..at + 8 + len]);
        }
        at += 12 + len;
    }
    let d = dict(&[
        ("Filter", name("FlateDecode")),
        (
            "DecodeParms",
            obj(&[
                ("Predictor", int(15)),
                ("Colors", int(channels as i64)),
                ("Columns", int(i64::from(width))),
            ]),
        ),
    ]);
    let flat = quire_pdf::filters::decode(&idat, &d, 1 << 30, 0, &mut Default::default()).unwrap();
    Png {
        width,
        height,
        kind,
        channels,
        flat,
    }
}

/// The samples of the PNG of one image.
fn pixels(doc: &Document, id: ObjId) -> Vec<u8> {
    read_png(&doc.extract_image(id, &png_options()).unwrap().data).flat
}

/// A real JPEG, gray or RGB, 24 pixels wide and high.
fn jpeg(format: PixelFormat) -> Vec<u8> {
    let mut doc = blank(1);
    let content = stream(
        &mut doc,
        &[],
        b"1 0 0 rg 0 0 50 100 re f 0 0 1 rg 50 0 50 50 re f",
    );
    patch(&mut doc, 0, &[("Contents", Object::Ref(content))]);
    let mut opts = RenderOptions::default();
    opts.width = Some(24);
    opts.format = format;
    doc.render_page(0, &opts).unwrap().to_jpeg(90).unwrap()
}

/// An 8 × 8 mid-gray baseline JPEG of `n` components.
fn flat_jpeg(n: u8) -> Vec<u8> {
    fn seg(out: &mut Vec<u8>, marker: u8, body: &[u8]) {
        out.extend_from_slice(&[0xff, marker]);
        out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
        out.extend_from_slice(body);
    }
    let mut out = vec![0xff, 0xd8];
    let mut q = vec![0];
    q.extend_from_slice(&[1; 64]);
    seg(&mut out, 0xdb, &q);
    let mut sof = vec![8, 0, 8, 0, 8, n];
    for i in 1..=n {
        sof.extend_from_slice(&[i, 0x11, 0]);
    }
    seg(&mut out, 0xc0, &sof);
    // One 1-bit code, for symbol 0.
    for class in [0u8, 1] {
        let mut t = vec![class << 4, 1];
        t.extend_from_slice(&[0; 15]);
        t.push(0);
        seg(&mut out, 0xc4, &t);
    }
    let mut sos = vec![n];
    for i in 1..=n {
        sos.extend_from_slice(&[i, 0]);
    }
    sos.extend_from_slice(&[0, 63, 0]);
    seg(&mut out, 0xda, &sos);
    // Per block: DC difference 0, end of block.
    let bits = 2 * usize::from(n);
    let mut scan = vec![0u8; bits.div_ceil(8)];
    if !bits.is_multiple_of(8) {
        *scan.last_mut().unwrap() = 0xff >> (bits % 8);
    }
    out.extend_from_slice(&scan);
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}

/// `jpg` with an EXIF orientation.
fn exif(jpg: &[u8], orientation: u8) -> Vec<u8> {
    let mut body = b"Exif\0\0".to_vec();
    body.extend_from_slice(&[
        0x49,
        0x49,
        42,
        0,
        8,
        0,
        0,
        0,
        1,
        0,
        0x12,
        1,
        3,
        0,
        1,
        0,
        0,
        0,
        orientation,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ]);
    let mut out = vec![0xff, 0xd8, 0xff, 0xe1, 0, body.len() as u8 + 2];
    out.extend_from_slice(&body);
    out.extend_from_slice(&jpg[2..]);
    out
}

fn deflate(data: &[u8]) -> Vec<u8> {
    quire_pdf::flate::deflate_zlib(data)
}

fn font(doc: &mut Document, base: &str) -> ObjId {
    add(
        doc,
        obj(&[
            ("Type", name("Font")),
            ("Subtype", name("TrueType")),
            ("BaseFont", name(base)),
        ]),
    )
}

// ---- listing ----------------------------------------------------------------

#[test]
fn listing_follows_every_kind_of_resources_once_per_object() {
    let mut doc = blank(3);
    let names = [
        "direct",
        "inForm",
        "inPattern",
        "inType3",
        "inAp",
        "inState",
        "inSoftMask",
        "inDr",
    ];
    let img: Vec<ObjId> = (0..names.len())
        .map(|i| image(&mut doc, i as i64 + 1, 1, &vec![0; i + 1], &[]))
        .collect();
    let plain = font(&mut doc, "Plain");
    let shared = font(&mut doc, "Shared");
    let state = font(&mut doc, "State");
    let dr = font(&mut doc, "Dr");
    let in_form = font(&mut doc, "InForm");
    let r = Object::Ref;
    let type3 = add(
        &mut doc,
        obj(&[
            ("Type", name("Font")),
            ("Subtype", name("Type3")),
            ("Name", name("T3")),
            ("Resources", x_one(img[3])),
        ]),
    );
    let a_form = form(
        &mut doc,
        obj(&[
            ("XObject", obj(&[("I", r(img[1]))])),
            ("Font", obj(&[("A", r(in_form)), ("B", r(shared))])),
        ]),
    );
    let pattern = stream(
        &mut doc,
        &[("PatternType", int(1)), ("Resources", x_one(img[2]))],
        b"",
    );
    let soft = form(&mut doc, x_one(img[6]));
    let res = add(
        &mut doc,
        obj(&[
            ("XObject", obj(&[("F", r(a_form)), ("I", r(img[0]))])),
            ("Pattern", obj(&[("P", r(pattern))])),
            (
                "Font",
                obj(&[
                    ("A", r(plain)),
                    ("B", r(shared)),
                    ("C", r(type3)),
                    (
                        "D",
                        obj(&[
                            ("Type", name("Font")),
                            ("Subtype", name("Type1")),
                            ("BaseFont", name("ABCDEF+Direct")),
                            ("Encoding", name("WinAnsiEncoding")),
                        ]),
                    ),
                ]),
            ),
            (
                "ExtGState",
                obj(&[
                    (
                        "G",
                        obj(&[
                            ("Font", array(&[r(state), int(12)])),
                            ("SMask", obj(&[("S", name("Alpha")), ("G", r(soft))])),
                        ]),
                    ),
                    ("H", obj(&[("SMask", name("None"))])),
                ]),
            ),
        ]),
    );
    // Pages 0 and 2 share the resources; page 1 inherits its own from /Pages.
    patch(&mut doc, 0, &[("Resources", r(res))]);
    patch(&mut doc, 2, &[("Resources", r(res))]);
    let parent = dict_at(&doc, page_id(&doc, 1))
        .get(b"Parent")
        .and_then(Object::as_ref_id)
        .unwrap();
    let mut pages = dict_at(&doc, parent);
    pages.insert(
        Name::from("Resources"),
        obj(&[
            ("XObject", obj(&[("I", r(img[0]))])),
            ("Font", obj(&[("A", r(shared))])),
        ]),
    );
    doc.set(parent, Object::Dict(pages));
    let on = form(&mut doc, x_one(img[4]));
    let down = form(&mut doc, x_one(img[5]));
    let annot = add(
        &mut doc,
        obj(&[
            ("Type", name("Annot")),
            ("Subtype", name("Stamp")),
            ("Rect", ints(&[0, 0, 1, 1])),
            ("AP", obj(&[("N", obj(&[("On", r(on))])), ("D", r(down))])),
        ]),
    );
    let second_id = page_id(&doc, 1);
    let mut second = dict_at(&doc, second_id);
    second.remove(b"Resources");
    second.insert(Name::from("Annots"), array(&[r(annot)]));
    doc.set(second_id, Object::Dict(second));
    let root = doc
        .trailer()
        .get(b"Root")
        .and_then(Object::as_ref_id)
        .unwrap();
    let mut catalog = dict_at(&doc, root);
    catalog.insert(
        Name::from("AcroForm"),
        obj(&[
            ("Fields", array(&[])),
            (
                "DR",
                obj(&[
                    ("Font", obj(&[("Helv", r(dr)), ("Again", r(plain))])),
                    ("XObject", obj(&[("I", r(img[7]))])),
                ]),
            ),
        ]),
    );
    doc.set(root, Object::Dict(catalog));

    let images = doc.images(None).unwrap();
    let seen: Vec<(&str, Vec<usize>)> = images
        .iter()
        .map(|i| (names[i.width as usize - 1], i.pages.clone()))
        .collect();
    assert_eq!(
        seen,
        [
            ("inForm", vec![0, 2]),
            ("direct", vec![0, 1, 2]),
            ("inPattern", vec![0, 2]),
            ("inType3", vec![0, 2]),
            ("inSoftMask", vec![0, 2]),
            ("inAp", vec![1]),
            ("inState", vec![1]),
            ("inDr", vec![]),
        ]
    );
    let d = &images[1];
    assert_eq!(
        (d.id, d.width, d.height, d.bits_per_component),
        (img[0], 1, 1, Some(8))
    );
    assert_eq!(d.color_space.as_deref(), Some("DeviceGray"));
    assert_eq!((&d.filter, d.stencil, d.mask), (&None, false, None));
    let one: Vec<&str> = doc
        .images(Some(1))
        .unwrap()
        .iter()
        .map(|i| names[i.width as usize - 1])
        .collect();
    assert_eq!(one, ["direct", "inAp", "inState"]);

    let fonts = doc.fonts(None).unwrap();
    let seen: Vec<(&str, Vec<usize>)> = fonts
        .iter()
        .map(|f| (f.name.as_str(), f.pages.clone()))
        .collect();
    assert_eq!(
        seen,
        [
            ("InForm", vec![0, 2]),
            ("Shared", vec![0, 1, 2]),
            ("Plain", vec![0, 2]),
            ("T3", vec![0, 2]),
            ("Direct", vec![0, 2]),
            ("State", vec![0, 2]),
            ("Dr", vec![]),
        ]
    );
    let direct = &fonts[4];
    assert_eq!(
        (direct.id, direct.subset, direct.font_type.as_str()),
        (None, true, "Type1")
    );
    assert_eq!(direct.encoding.as_deref(), Some("WinAnsiEncoding"));
    assert_eq!((direct.format, direct.file), (None, None));
    assert_eq!(fonts[3].font_type, "Type3");
    let one: Vec<String> = doc
        .fonts(Some(1))
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(one, ["Shared"]);
    for e in [doc.images(Some(3)).err(), doc.fonts(Some(usize::MAX)).err()] {
        assert_eq!(e.unwrap().kind, ErrorKind::InvalidArgument);
    }
    // The same after a save.
    let back = Document::open(
        doc.save(&Default::default()).unwrap(),
        OpenOptions::default(),
    )
    .unwrap();
    let sorted = |v: Vec<quire_pdf::ImageEntry>| {
        let mut w: Vec<u64> = v.iter().map(|i| i.width).collect();
        w.sort_unstable();
        w
    };
    assert_eq!(sorted(back.images(None).unwrap()), sorted(images));
}

#[test]
fn image_entries_name_the_stored_format_and_the_mask() {
    let mut doc = blank(1);
    let soft = image(&mut doc, 2, 1, &[0, 255], &[]);
    let hard = stencil(&mut doc, 8, &[0x0f], &[]);
    let space = array(&[
        name("Indexed"),
        name("DeviceRGB"),
        int(1),
        string(&[1, 2, 3, 4, 5, 6]),
    ]);
    let indexed = image(
        &mut doc,
        2,
        1,
        &[0, 1],
        &[("ColorSpace", space), ("Mask", Object::Ref(hard))],
    );
    let both = image(
        &mut doc,
        3,
        1,
        &[0, 0, 0],
        &[
            ("SMask", Object::Ref(soft)),
            ("Mask", Object::Ref(hard)),
            (
                "Filter",
                array(&[name("ASCIIHexDecode"), name("DCTDecode")]),
            ),
        ],
    );
    let keyed = image(&mut doc, 4, 1, &[0; 4], &[("Mask", ints(&[0, 0]))]);
    resources(
        &mut doc,
        &[("A", indexed), ("B", both), ("C", keyed), ("D", hard)],
    );
    let e = doc.images(None).unwrap();
    assert_eq!(e[0].color_space.as_deref(), Some("Indexed"));
    assert_eq!(e[0].mask, Some(hard));
    assert_eq!(e[1].mask, Some(soft));
    assert_eq!(e[1].filter.as_deref(), Some("DCTDecode"));
    assert_eq!(e[2].mask, None);
    assert_eq!(
        (e[3].stencil, &e[3].color_space, e[3].bits_per_component),
        (true, &None, Some(1))
    );
}

#[test]
fn cycles_and_deep_nesting_end() {
    let mut doc = blank(2);
    let img = image(&mut doc, 1, 1, &[0], &[]);
    let r = Object::Ref;
    let ids: Vec<ObjId> = (0..5).map(|_| add(&mut doc, Object::Null)).collect();
    let [own, res, type3, a, b] = ids[..] else {
        unreachable!()
    };
    doc.set(a, r(b));
    doc.set(b, r(a));
    let looped = form(&mut doc, r(res));
    let pattern = stream(
        &mut doc,
        &[("PatternType", int(1)), ("Resources", r(res))],
        b"",
    );
    doc.set(
        type3,
        obj(&[
            ("Type", name("Font")),
            ("Subtype", name("Type3")),
            ("Resources", r(res)),
        ]),
    );
    let mut deep = x_one(img);
    let mut chain = img;
    for _ in 0..5000 {
        chain = form(&mut doc, deep);
        deep = obj(&[("XObject", obj(&[("F", r(chain))]))]);
    }
    doc.set(
        res,
        obj(&[
            (
                "XObject",
                obj(&[("L", r(looped)), ("A", r(a)), ("D", r(chain))]),
            ),
            ("Pattern", obj(&[("P", r(pattern)), ("A", r(a))])),
            ("Font", obj(&[("T", r(type3)), ("A", r(a))])),
            ("ExtGState", obj(&[("G", r(a))])),
        ]),
    );
    doc.set(own, r(own));
    patch(&mut doc, 0, &[("Resources", r(res)), ("Annots", r(a))]);
    let second_id = page_id(&doc, 1);
    let mut second = dict_at(&doc, second_id);
    second.remove(b"Resources");
    second.insert(Name::from("Parent"), r(second_id));
    second.insert(
        Name::from("Annots"),
        array(&[
            r(a),
            r(own),
            obj(&[("AP", r(a))]),
            obj(&[("AP", obj(&[("N", r(own))]))]),
        ]),
    );
    doc.set(second_id, Object::Dict(second));
    let pages: Vec<Vec<usize>> = doc
        .images(None)
        .unwrap()
        .into_iter()
        .map(|i| i.pages)
        .collect();
    assert_eq!(pages, [vec![0]]);
    assert_eq!(doc.fonts(None).unwrap().len(), 1);
    let opts = ExtractImageOptions::default();
    for id in [a, own] {
        refused(&doc, id, ErrorKind::InvalidArgument, &opts);
        assert!(doc.extract_font(id).is_err());
    }
    // A colour space and a mask that lead back to the image.
    let cyclic = image(&mut doc, 1, 1, &[9], &[]);
    let space = add(&mut doc, Object::Null);
    doc.set(space, array(&[name("Indexed"), r(space), int(1), r(space)]));
    let Object::Stream(mut s) = doc.get(cyclic).unwrap().clone() else {
        unreachable!()
    };
    for (k, v) in [
        ("SMask", r(cyclic)),
        ("ColorSpace", r(space)),
        ("DecodeParms", r(a)),
    ] {
        s.dict.insert(Name::from(k), v);
    }
    doc.set(cyclic, Object::Stream(s));
    let _ = doc.extract_image(cyclic, &opts);
}

#[test]
fn a_value_of_any_wrong_type_is_an_error_or_a_result() {
    let mut doc = blank(1);
    let r = Object::Ref;
    let soft = image(&mut doc, 2, 2, &[1, 2, 3, 4], &[]);
    let profile = stream(&mut doc, &[("N", int(1))], b"x");
    let space = add(&mut doc, array(&[name("ICCBased"), r(profile)]));
    let img = image(
        &mut doc,
        2,
        2,
        &[1, 2, 3, 4],
        &[
            ("SMask", r(soft)),
            ("ColorSpace", r(space)),
            ("Decode", ints(&[0, 1])),
        ],
    );
    let jpg = image(
        &mut doc,
        8,
        8,
        &deflate(&flat_jpeg(1)),
        &[
            ("Filter", array(&[name("FlateDecode"), name("DCTDecode")])),
            ("DecodeParms", array(&[Object::Null, obj(&[])])),
        ],
    );
    let file = stream(&mut doc, &[("Subtype", name("Type1C"))], &[1, 0, 4, 1]);
    let descriptor = add(
        &mut doc,
        obj(&[("Type", name("FontDescriptor")), ("FontFile3", r(file))]),
    );
    let cid = add(
        &mut doc,
        obj(&[
            ("Type", name("Font")),
            ("Subtype", name("CIDFontType0")),
            ("BaseFont", name("ABCDEF+C")),
            ("FontDescriptor", r(descriptor)),
        ]),
    );
    let type0 = add(
        &mut doc,
        obj(&[
            ("Type", name("Font")),
            ("Subtype", name("Type0")),
            ("BaseFont", name("C")),
            ("Encoding", name("Identity-H")),
            ("DescendantFonts", array(&[r(cid)])),
        ]),
    );
    let appearance = form(&mut doc, x_one(img));
    let inner = form(&mut doc, x_one(img));
    let pattern = stream(
        &mut doc,
        &[("PatternType", int(1)), ("Resources", x_one(img))],
        b"",
    );
    let res = add(
        &mut doc,
        obj(&[
            (
                "XObject",
                obj(&[("I", r(img)), ("J", r(jpg)), ("F", r(inner))]),
            ),
            ("Pattern", obj(&[("P", r(pattern))])),
            ("Font", obj(&[("F", r(type0))])),
            (
                "ExtGState",
                obj(&[(
                    "G",
                    obj(&[
                        ("Font", array(&[r(type0), int(1)])),
                        ("SMask", obj(&[("G", r(appearance))])),
                    ]),
                )]),
            ),
        ]),
    );
    let annot = add(
        &mut doc,
        obj(&[("AP", obj(&[("N", obj(&[("On", r(appearance))]))]))]),
    );
    patch(
        &mut doc,
        0,
        &[("Resources", r(res)), ("Annots", array(&[r(annot)]))],
    );
    let root = doc
        .trailer()
        .get(b"Root")
        .and_then(Object::as_ref_id)
        .unwrap();
    let form_id = add(&mut doc, obj(&[("DR", r(res))]));
    let mut catalog = dict_at(&doc, root);
    catalog.insert(Name::from("AcroForm"), r(form_id));
    doc.set(root, Object::Dict(catalog));

    let wrong = [
        Object::Null,
        Object::Bool(true),
        int(-1),
        int(0),
        Object::Real(1.5),
        Object::Real(1e300),
        int(i64::MAX),
        string(b"x"),
        name("Foo"),
        array(&[]),
        array(&[Object::Null]),
        array(&[name("Foo")]),
        obj(&[]),
        r(ObjId::new(99999, 0)),
        r(root),
        r(res),
    ];
    // Every dictionary value and array element of `value`, replaced.
    fn places(value: &Object) -> Vec<Box<dyn Fn(&Object) -> Object + '_>> {
        let mut out: Vec<Box<dyn Fn(&Object) -> Object + '_>> = Vec::new();
        match value {
            Object::Dict(d) => {
                for (k, v) in d.iter() {
                    out.push(Box::new(move |new| {
                        let mut c = d.clone();
                        c.insert(k.clone(), new.clone());
                        Object::Dict(c)
                    }));
                    for put in places(v) {
                        out.push(Box::new(move |new| {
                            let mut c = d.clone();
                            c.insert(k.clone(), put(new));
                            Object::Dict(c)
                        }));
                    }
                }
            }
            Object::Array(a) => {
                for (i, v) in a.iter().enumerate() {
                    out.push(Box::new(move |new| {
                        let mut c = a.clone();
                        c[i] = new.clone();
                        Object::Array(c)
                    }));
                    for put in places(v) {
                        out.push(Box::new(move |new| {
                            let mut c = a.clone();
                            c[i] = put(new);
                            Object::Array(c)
                        }));
                    }
                }
            }
            _ => {}
        }
        out
    }
    let opts = ExtractImageOptions::default();
    let exercise = |doc: &Document| {
        for e in doc.images(None).unwrap_or_default() {
            let _ = doc.extract_image(e.id, &opts);
        }
        for e in doc.fonts(None).unwrap_or_default() {
            if let Some(id) = e.id.or(e.file) {
                let _ = doc.extract_font(id);
            }
        }
        for id in [img, jpg] {
            let _ = doc.extract_image(id, &opts);
        }
        let _ = doc.extract_font(type0);
    };
    let page = page_id(&doc, 0);
    for id in [
        page, root, res, img, jpg, soft, space, descriptor, cid, type0, annot, appearance, file,
    ] {
        let original = doc.get(id).unwrap().clone();
        let value = match &original {
            Object::Stream(s) => Object::Dict(s.dict.clone()),
            other => other.clone(),
        };
        for put in places(&value) {
            for bad in &wrong {
                let changed = match (put(bad), &original) {
                    (Object::Dict(d), Object::Stream(s)) => Object::Stream(Box::new(Stream {
                        dict: d,
                        data: s.data.clone(),
                    })),
                    (other, _) => other,
                };
                doc.set(id, changed);
                if doc.page_tree().is_ok_and(|t| !t.pages.is_empty()) {
                    exercise(&doc);
                }
                doc.set(id, original.clone());
            }
        }
    }
    assert_eq!(doc.images(None).unwrap().len(), 2);
}

#[test]
fn too_many_pages_times_objects_is_refused_one_page_is_not() {
    let mut doc = blank(3000);
    let ids: Vec<(String, Object)> = (0..2000)
        .map(|i| {
            (
                format!("I{i}"),
                Object::Ref(image(&mut doc, 1, 1, &[0], &[])),
            )
        })
        .collect();
    let mut x = Dict::new();
    for (k, v) in ids {
        x.insert(Name::from(k.as_str()), v);
    }
    let shared = form(&mut doc, obj(&[("XObject", Object::Dict(x))]));
    for i in 0..3000 {
        let res = x_one(shared);
        patch(&mut doc, i, &[("Resources", res)]);
    }
    let e = doc.images(None).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Limit(quire_pdf::LimitKind::ObjectCount));
    assert!(e.message().contains("one page"), "{e}");
    assert_eq!(doc.images(Some(2999)).unwrap().len(), 2000);
}

// ---- image pixels -----------------------------------------------------------

#[test]
fn pngs_hold_the_images_exact_samples() {
    let mut doc = blank(1);
    let colours = [
        255, 0, 0, 1, 2, 3, 100, 150, 200, 9, 8, 7, 0, 0, 0, 255, 255, 255,
    ];
    let colour = image(&mut doc, 3, 2, &colours, &[rgb()]);
    let out = extract(&doc, colour);
    assert_eq!((out.format, out.width, out.height), (ImageFile::Png, 3, 2));
    assert_eq!((out.format.mime(), out.format.ext()), ("image/png", "png"));
    assert!(out.warnings.is_empty());
    assert_eq!(read_png(&out.data).flat, colours);
    let gray = [0, 1, 127, 128, 254, 255];
    let id = image(&mut doc, 2, 3, &gray, &[]);
    assert_eq!(pixels(&doc, id), gray);
    let bits = image(
        &mut doc,
        10,
        2,
        &[0b1011_0010, 0b0100_0000, 0b0000_0001, 0b1100_0000],
        &[("BitsPerComponent", int(1))],
    );
    let got: String = pixels(&doc, bits)
        .iter()
        .map(|v| if *v == 255 { '1' } else { '0' })
        .collect();
    assert_eq!(got, "10110010010000000111");
    let space = array(&[
        name("Indexed"),
        name("DeviceRGB"),
        int(2),
        string(&[10, 20, 30, 40, 50, 60, 70, 80, 90]),
    ]);
    let indexed = image(&mut doc, 3, 1, &[2, 0, 1], &[("ColorSpace", space)]);
    assert_eq!(pixels(&doc, indexed), [70, 80, 90, 10, 20, 30, 40, 50, 60]);
    // 16 bits become 8, and /Decode is applied.
    let deep = image(
        &mut doc,
        2,
        1,
        &[255, 255, 0, 0],
        &[("BitsPerComponent", int(16))],
    );
    assert_eq!(pixels(&doc, deep), [255, 0]);
    let inverted = image(&mut doc, 2, 1, &[0, 200], &[("Decode", ints(&[1, 0]))]);
    assert_eq!(pixels(&doc, inverted), [255, 55]);
    // Long thin images keep their size.
    let thin = image(&mut doc, 20000, 1, &[5; 20000], &[]);
    assert_eq!(extract(&doc, thin).width, 20000);
}

#[test]
fn soft_masks_become_alpha_at_the_finer_size_of_the_two() {
    let mut doc = blank(1);
    let mask = image(&mut doc, 2, 2, &[255, 128, 64, 0], &[]);
    let data = [200, 0, 0, 200, 0, 0, 200, 0, 0, 200, 0, 0];
    let masked = image(
        &mut doc,
        2,
        2,
        &data,
        &[rgb(), ("SMask", Object::Ref(mask))],
    );
    let got = read_png(&extract(&doc, masked).data);
    assert_eq!(got.kind, 6);
    let px = got.pixels();
    assert_eq!(
        px.iter().map(|p| p[3]).collect::<Vec<_>>(),
        [255, 128, 64, 0]
    );
    assert_eq!(&px[0][..3], [200, 0, 0]);
    assert!(px[1][0].abs_diff(200) <= 1);
    // The mask on its own is a gray picture.
    assert_eq!(pixels(&doc, mask), [255, 128, 64, 0]);

    let fine = image(&mut doc, 4, 2, &[255, 255, 255, 255, 0, 255, 0, 255], &[]);
    let coarse = image(&mut doc, 2, 1, &[50, 250], &[("SMask", Object::Ref(fine))]);
    let out = extract(&doc, coarse);
    assert_eq!((out.width, out.height), (4, 2));
    let big = read_png(&out.data);
    assert_eq!(
        &big.pixels()[..4],
        [[50, 255], [50, 255], [250, 255], [250, 255]]
    );
    assert_eq!(
        big.pixels().iter().map(|p| p[1]).collect::<Vec<_>>(),
        [255, 255, 255, 255, 0, 255, 0, 255]
    );

    // An explicit /Mask stencil: sample 1 is masked out.
    let hard = stencil(&mut doc, 8, &[0b0000_1111], &[]);
    let holed = image(&mut doc, 8, 1, &[90; 8], &[("Mask", Object::Ref(hard))]);
    let alpha: Vec<u8> = read_png(&extract(&doc, holed).data)
        .pixels()
        .iter()
        .map(|p| p[1])
        .collect();
    assert_eq!(alpha, [255, 255, 255, 255, 0, 0, 0, 0]);
}

#[test]
fn a_mask_that_cant_be_decoded_is_reported() {
    let mut doc = blank(1);
    let mask = image(
        &mut doc,
        2,
        1,
        &[1, 2, 3],
        &[
            ("Filter", name("JBIG2Decode")),
            ("BitsPerComponent", int(1)),
        ],
    );
    let img = image(&mut doc, 2, 1, &[10, 20], &[("SMask", Object::Ref(mask))]);
    let out = extract(&doc, img);
    assert_eq!(read_png(&out.data).flat, [10, 20]);
    assert_eq!(codes(&doc, img), ["undecoded-mask"]);
    // The renderer takes one component only.
    let colour = image(
        &mut doc,
        24,
        24,
        &jpeg(PixelFormat::Rgb),
        &[rgb(), ("Filter", name("DCTDecode"))],
    );
    let img = image(&mut doc, 2, 1, &[10, 20], &[("SMask", Object::Ref(colour))]);
    assert_eq!(codes(&doc, img), ["undecoded-mask"]);
    // A mask that is opaque throughout is fine, and so is one that masks
    // itself.
    let own = image(&mut doc, 2, 1, &[255, 255], &[]);
    let Object::Stream(mut s) = doc.get(own).unwrap().clone() else {
        unreachable!()
    };
    s.dict.insert(Name::from("SMask"), Object::Ref(own));
    doc.set(own, Object::Stream(s));
    let img = image(&mut doc, 2, 1, &[10, 20], &[("SMask", Object::Ref(own))]);
    assert!(codes(&doc, img).is_empty());
    // Extracted itself, it has no mask to use.
    assert_eq!(codes(&doc, own), ["undecoded-mask"]);
}

#[test]
fn the_size_is_the_datas_own_never_scaled_down() {
    let mut doc = blank(1);
    let big = image(
        &mut doc,
        5,
        4,
        &jpeg(PixelFormat::Rgb),
        &[rgb(), ("Filter", name("DCTDecode"))],
    );
    let png = doc.extract_image(big, &png_options()).unwrap();
    assert_eq!((png.width, png.height), (24, 24));
    let opts = ExtractImageOptions {
        max_bytes: 24 * 24 * 4 - 1,
        ..png_options()
    };
    let msg = refused(&doc, big, ErrorKind::InvalidArgument, &opts);
    assert!(msg.contains("max_bytes"), "{msg}");
}

#[test]
fn missing_samples_are_reported() {
    let mut doc = blank(1);
    let one_bit = ("BitsPerComponent", int(1));
    let a = image(&mut doc, 4, 4, &[9, 9, 9], &[]);
    assert_eq!(codes(&doc, a), ["short-image-data"]);
    assert_eq!(
        extract(&doc, a).warnings[0].message,
        "the image has 3 of its 16 bytes; the rest reads as zeros"
    );
    let b = image(&mut doc, 4, 4, &[], &[]);
    assert_eq!(codes(&doc, b), ["short-image-data"]);
    let c = image(
        &mut doc,
        9,
        2,
        &[1, 2, 3, 4],
        std::slice::from_ref(&one_bit),
    );
    assert!(codes(&doc, c).is_empty());
    let d = image(&mut doc, 9, 2, &[1, 2, 3], &[one_bit]);
    assert_eq!(codes(&doc, d), ["short-image-data"]);
}

#[test]
fn a_colour_space_only_a_page_can_name_is_refused() {
    let mut doc = blank(1);
    let named = image(&mut doc, 2, 1, &[0, 1], &[("ColorSpace", name("CS0"))]);
    let msg = refused(&doc, named, ErrorKind::Unsupported, &Default::default());
    assert!(msg.contains("CS0"), "{msg}");
}

#[test]
fn a_stencil_is_black_where_it_paints() {
    let mut doc = blank(1);
    let mut check = |extra: &[(&str, Object)], want: [u8; 8]| {
        let id = stencil(&mut doc, 8, &[0b0000_1111], extra);
        assert_eq!(pixels(&doc, id), want);
    };
    check(&[], [0, 0, 0, 0, 255, 255, 255, 255]);
    check(
        &[("Decode", ints(&[0, 1]))],
        [0, 0, 0, 0, 255, 255, 255, 255],
    );
    check(
        &[("Decode", ints(&[1, 0]))],
        [255, 255, 255, 255, 0, 0, 0, 0],
    );
}

#[test]
fn an_output_intent_does_not_change_extracted_colours() {
    let cmyk = [255, 0, 0, 0, 0, 255, 128, 10];
    let space = ("ColorSpace", name("DeviceCMYK"));
    let mut plain = blank(1);
    let id = image(&mut plain, 2, 1, &cmyk, std::slice::from_ref(&space));
    let want = pixels(&plain, id);

    let mut doc = blank(1);
    let id = image(&mut doc, 2, 1, &cmyk, &[space]);
    let profile = stream(&mut doc, &[("N", int(4))], &cmyk_profile());
    let root = doc
        .trailer()
        .get(b"Root")
        .and_then(Object::as_ref_id)
        .unwrap();
    let mut catalog = dict_at(&doc, root);
    catalog.insert(
        Name::from("OutputIntents"),
        array(&[obj(&[("DestOutputProfile", Object::Ref(profile))])]),
    );
    doc.set(root, Object::Dict(catalog));
    assert_eq!(pixels(&doc, id), want);
    // The profile is in use: the page renders otherwise.
    let draw = |doc: &mut Document| {
        resources(doc, &[("I", id)]);
        let content = stream(doc, &[], b"100 0 0 100 0 0 cm /I Do");
        patch(doc, 0, &[("Contents", Object::Ref(content))]);
        doc.render_page(0, &Default::default()).unwrap().data
    };
    assert_ne!(draw(&mut doc), draw(&mut plain));
}

/// A CMYK ICC profile that makes everything dark: an `A2B0` table of zeros.
fn cmyk_profile() -> Vec<u8> {
    let mut tag = b"mft1\0\0\0\0".to_vec();
    tag.extend_from_slice(&[4, 3, 2, 0]);
    for v in [1u32, 0, 0, 0, 1, 0, 0, 0, 1] {
        tag.extend_from_slice(&(v << 16).to_be_bytes());
    }
    for _ in 0..4 {
        tag.extend((0..=255u8).collect::<Vec<_>>());
    }
    tag.extend_from_slice(&[0; 48]);
    for _ in 0..3 {
        tag.extend((0..=255u8).collect::<Vec<_>>());
    }
    let mut out = vec![0u8; 128];
    out[8] = 2;
    out[12..16].copy_from_slice(b"prtr");
    out[16..20].copy_from_slice(b"CMYK");
    out[20..24].copy_from_slice(b"Lab ");
    out[36..40].copy_from_slice(b"acsp");
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(b"A2B0");
    out.extend_from_slice(&144u32.to_be_bytes());
    out.extend_from_slice(&(tag.len() as u32).to_be_bytes());
    out.extend(tag);
    let len = out.len() as u32;
    out[..4].copy_from_slice(&len.to_be_bytes());
    out
}

#[test]
fn a_jpeg_is_returned_as_stored_through_any_leading_filters() {
    let mut doc = blank(1);
    let colour = jpeg(PixelFormat::Rgb);
    let gray = jpeg(PixelFormat::Gray);
    let dct = ("Filter", name("DCTDecode"));
    let chain = |first: &str| ("Filter", array(&[name(first), name("DCTDecode")]));
    let hex: String = colour
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        + ">";
    // PNG rows of one byte each, unfiltered.
    let rows: Vec<u8> = colour.iter().flat_map(|b| [0, *b]).collect();
    let parms = add(
        &mut doc,
        obj(&[("Predictor", int(12)), ("Columns", int(1))]),
    );
    let profile = stream(&mut doc, &[("N", int(3))], b"x");
    let icc = array(&[name("ICCBased"), Object::Ref(profile)]);
    let mut img = |data: &[u8], extra: &[(&str, Object)]| image(&mut doc, 24, 24, data, extra);
    let cases = [
        (img(&colour, &[rgb(), dct.clone()]), &colour),
        (
            img(
                &colour,
                &[
                    dct.clone(),
                    ("ImageMask", Object::Bool(false)),
                    ("Decode", ints(&[0, 1, 0, 1, 0, 1])),
                    ("ColorSpace", Object::Null),
                ],
            ),
            &colour,
        ),
        (img(&gray, std::slice::from_ref(&dct)), &gray),
        (
            img(&deflate(&colour), &[rgb(), chain("FlateDecode")]),
            &colour,
        ),
        (
            img(
                hex.as_bytes(),
                &[
                    rgb(),
                    chain("ASCIIHexDecode"),
                    ("DecodeParms", array(&[Object::Null, Object::Null])),
                ],
            ),
            &colour,
        ),
        (
            img(
                &deflate(&rows),
                &[
                    rgb(),
                    chain("FlateDecode"),
                    ("DecodeParms", array(&[Object::Ref(parms), Object::Null])),
                ],
            ),
            &colour,
        ),
        (img(&colour, &[dct, ("ColorSpace", icc)]), &colour),
    ];
    for (i, (id, want)) in cases.iter().enumerate() {
        let got = extract(&doc, *id);
        assert_eq!(
            (got.format, got.width, got.height, got.warnings.len()),
            (ImageFile::Jpeg, 24, 24, 0),
            "case {i}"
        );
        assert_eq!(&got.data, *want, "case {i}");
    }
    let png = doc.extract_image(cases[0].0, &png_options()).unwrap();
    assert_eq!(png.format, ImageFile::Png);
}

#[test]
fn a_jpeg_the_file_alone_doesnt_show_becomes_a_png() {
    let mut doc = blank(1);
    let colour = jpeg(PixelFormat::Rgb);
    let smask = image(&mut doc, 1, 1, &[128], &[]);
    let hard = stencil(&mut doc, 1, &[0], &[]);
    let gray_profile = stream(&mut doc, &[("N", int(4))], b"x");
    let cmyk = flat_jpeg(4);
    let stored = |doc: &mut Document, extra: &[(&str, Object)], file: &[u8], size: i64| {
        let mut all = vec![rgb(), ("Filter", name("DCTDecode"))];
        all.extend_from_slice(extra);
        image(doc, size, size, file, &all)
    };
    let decode = ints(&[1, 0, 1, 0, 1, 0]);
    let cases: Vec<(&str, Vec<(&str, Object)>, &[u8], i64)> = vec![
        ("smask", vec![("SMask", Object::Ref(smask))], &colour, 24),
        ("mask", vec![("Mask", Object::Ref(hard))], &colour, 24),
        ("decode", vec![("Decode", decode)], &colour, 24),
        (
            "colorTransform",
            vec![("DecodeParms", obj(&[("ColorTransform", int(0))]))],
            &colour,
            24,
        ),
        ("cmyk", vec![("ColorSpace", name("DeviceCMYK"))], &cmyk, 8),
        ("cmykNoSpace", vec![("ColorSpace", Object::Null)], &cmyk, 8),
        (
            "components",
            vec![("ColorSpace", name("DeviceGray"))],
            &colour,
            24,
        ),
        (
            "profile",
            vec![(
                "ColorSpace",
                array(&[name("ICCBased"), Object::Ref(gray_profile)]),
            )],
            &colour,
            24,
        ),
    ];
    for (case, extra, file, size) in cases {
        let id = stored(&mut doc, &extra, file, size);
        let got = extract(&doc, id);
        assert_eq!(got.format, ImageFile::Png, "{case}");
        assert_eq!(
            (i64::from(got.width), i64::from(got.height)),
            (size, size),
            "{case}"
        );
    }
    let turned = stored(&mut doc, &[], &exif(&colour, 6), 24);
    assert_eq!(extract(&doc, turned).format, ImageFile::Png);
    let upright = stored(&mut doc, &[], &exif(&colour, 1), 24);
    assert_eq!(extract(&doc, upright).format, ImageFile::Jpeg);
    // PDF ignores the EXIF orientation: not turned.
    let plain = stored(&mut doc, &[], &colour, 24);
    assert_eq!(
        extract(&doc, turned).data,
        doc.extract_image(plain, &png_options()).unwrap().data
    );
}

fn data(file: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn jpeg_2000_is_returned_as_stored_and_a_png_needs_the_decoder() {
    let mut doc = blank(1);
    let jp2 = data("jpx-rgb.jp2");
    let j2k = data("jpx-index.j2k");
    let jpx = |doc: &mut Document, file: &[u8], extra: &[(&str, Object)]| {
        let mut all = vec![
            ("Filter", name("JPXDecode")),
            ("ColorSpace", Object::Null),
            ("BitsPerComponent", Object::Null),
        ];
        all.extend_from_slice(extra);
        image(doc, 16, 8, file, &all)
    };
    let none = ExtractImageOptions {
        codecs: Codecs::none(),
        ..ExtractImageOptions::default()
    };
    let none_png = ExtractImageOptions {
        png: true,
        ..none.clone()
    };
    let a = jpx(&mut doc, &jp2, &[]);
    let b = jpx(&mut doc, &j2k, &[("ColorSpace", name("DeviceGray"))]);
    for (id, file, format, mime, ext) in [
        (a, &jp2, ImageFile::Jp2, "image/jp2", "jp2"),
        (b, &j2k, ImageFile::J2k, "image/j2c", "j2k"),
    ] {
        let got = doc.extract_image(id, &none).unwrap();
        assert_eq!(
            (got.format, got.format.mime(), got.format.ext()),
            (format, mime, ext)
        );
        assert_eq!((got.width, got.height, &got.data), (16, 8, file));
        let msg = refused(&doc, id, ErrorKind::Unsupported, &none_png);
        assert!(msg.contains("JPXDecode"), "{msg}");
    }
    // The size is the file's own. Colours the dictionary overrides, and
    // alpha it doesn't mention, need a PNG.
    let sized = jpx(&mut doc, &jp2, &[("Width", int(1000)), ("Height", int(3))]);
    assert_eq!(doc.extract_image(sized, &none).unwrap().width, 16);
    let rgba = data("jpx-rgba.jp2");
    let asked = jpx(&mut doc, &rgba, &[("SMaskInData", int(1))]);
    assert_eq!(
        doc.extract_image(asked, &none).unwrap().format,
        ImageFile::Jp2
    );
    for (file, extra) in [
        (&rgba[..], vec![]),
        (&jp2[..], vec![("ColorSpace", name("DeviceGray"))]),
        (&jp2[..40], vec![]),
        // Neither signature: not a file of its own.
        (b"junk".as_slice(), vec![]),
    ] {
        let id = jpx(&mut doc, file, &extra);
        let msg = refused(&doc, id, ErrorKind::Unsupported, &none);
        assert!(msg.contains("JPXDecode"), "{msg}");
    }
    let jbig2 = image(
        &mut doc,
        8,
        8,
        &[0],
        &[
            ("Filter", name("JBIG2Decode")),
            ("BitsPerComponent", int(1)),
        ],
    );
    let msg = refused(&doc, jbig2, ErrorKind::Unsupported, &none);
    assert!(msg.contains("JBIG2Decode"), "{msg}");
    // With the built-in decoders.
    for id in [a, b] {
        let png = read_png(&doc.extract_image(id, &png_options()).unwrap().data);
        assert_eq!((png.width, png.height), (16, 8));
    }
}

#[test]
fn what_cant_be_decoded_or_is_too_large_is_refused() {
    let mut doc = blank(1);
    let opts = ExtractImageOptions::default();
    let odd = image(&mut doc, 4, 4, &[1], &[("Filter", name("Foo"))]);
    assert!(refused(&doc, odd, ErrorKind::Unsupported, &opts).contains("Foo"));
    let empty = image(&mut doc, 0, 4, &[1], &[]);
    refused(&doc, empty, ErrorKind::Unsupported, &opts);
    for (w, h) in [
        (int(30000), int(30000)),
        (int(4_000_000_000), int(4_000_000_000)),
        (Object::Real(1e300), int(2)),
    ] {
        let id = image(&mut doc, 1, 1, &[0], &[("Width", w), ("Height", h)]);
        assert!(refused(&doc, id, ErrorKind::Unsupported, &opts).contains("268 million"));
    }
    let huge = image(&mut doc, 30000, 30000, &[0], &[]);
    let masked = image(&mut doc, 2, 2, &[0; 4], &[("SMask", Object::Ref(huge))]);
    assert!(refused(&doc, masked, ErrorKind::Unsupported, &opts).contains("268 million"));
    // Never scaled down: refused, or whole with a larger max_bytes.
    let large = image(&mut doc, 200, 100, &[0; 20000], &[]);
    let max = |max_bytes| ExtractImageOptions {
        max_bytes,
        ..ExtractImageOptions::default()
    };
    let msg = refused(&doc, large, ErrorKind::InvalidArgument, &max(79_999));
    assert!(msg.contains("80000"), "{msg}");
    assert_eq!(doc.extract_image(large, &max(80_000)).unwrap().width, 200);
    let over = image(
        &mut doc,
        8193,
        8192,
        &vec![0; 1025 * 8192],
        &[("BitsPerComponent", int(1))],
    );
    assert!(refused(&doc, over, ErrorKind::InvalidArgument, &opts).contains("max_bytes"));
    assert_eq!(doc.extract_image(over, &max(1 << 29)).unwrap().width, 8193);
    let img = image(&mut doc, 1, 1, &[0], &[]);
    refused(&doc, img, ErrorKind::InvalidArgument, &max(0));
    let a_form = form(&mut doc, obj(&[]));
    let root = doc
        .trailer()
        .get(b"Root")
        .and_then(Object::as_ref_id)
        .unwrap();
    for id in [ObjId::new(99999, 0), ObjId::new(0, 0), root, a_form] {
        let msg = refused(&doc, id, ErrorKind::InvalidArgument, &opts);
        assert!(msg.ends_with("is not an image XObject"), "{msg}");
    }
}

#[test]
fn strict_mode_limits_and_warnings_carry_over_to_the_decode() {
    let mut doc = blank(1);
    let damaged = deflate(&[7; 10000])[..20].to_vec();
    let a = image(
        &mut doc,
        100,
        100,
        &damaged,
        &[("Filter", name("FlateDecode"))],
    );
    let b = image(&mut doc, 100, 100, &[1; 10000], &[]);
    let mut long = flat_jpeg(1);
    long.extend_from_slice(&[0; 5000]);
    let c = image(
        &mut doc,
        8,
        8,
        &deflate(&long),
        &[("Filter", array(&[name("FlateDecode"), name("DCTDecode")]))],
    );
    resources(&mut doc, &[("A", a), ("B", b), ("C", c)]);
    let saved = doc.save(&Default::default()).unwrap();

    let lenient = Document::open(saved.clone(), OpenOptions::default()).unwrap();
    let ids =
        |d: &Document| -> Vec<ObjId> { d.images(None).unwrap().iter().map(|e| e.id).collect() };
    let first = ids(&lenient)[0];
    assert_eq!(codes(&lenient, first)[0], "corrupt-flate");
    // Again: each extraction reports its own.
    assert_eq!(codes(&lenient, first)[0], "corrupt-flate");

    let strict = Document::open(
        saved.clone(),
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let e = strict
        .extract_image(ids(&strict)[0], &Default::default())
        .unwrap_err();
    assert_eq!(e.code, Some(quire_pdf::WarningCode::CorruptFlate));
    assert_eq!((e.obj, e.offset), (None, None));

    let tight = OpenOptions {
        limits: Limits {
            max_stream_decoded: 1000,
            ..Limits::default()
        },
        ..OpenOptions::default()
    };
    let limited = Document::open(saved, tight.clone()).unwrap();
    let over = ErrorKind::Limit(quire_pdf::LimitKind::StreamDecoded);
    for id in &ids(&limited)[1..] {
        refused(&limited, *id, over, &Default::default());
        refused(&limited, *id, over, &png_options());
    }
    // A mask that can't be decoded is an error, not an opaque picture.
    let mut doc = blank(1);
    let mask = image(&mut doc, 100, 100, &[0; 10000], &[]);
    let masked = image(&mut doc, 10, 10, &[1; 100], &[("SMask", Object::Ref(mask))]);
    resources(&mut doc, &[("I", masked)]);
    let capped = Document::open(doc.save(&Default::default()).unwrap(), tight).unwrap();
    let id = capped.images(None).unwrap()[0].id;
    refused(&capped, id, over, &Default::default());
}

// ---- fonts ------------------------------------------------------------------

/// A font dictionary whose descriptor embeds `data` under `key`.
fn embedded(doc: &mut Document, key: &str, extra: &[(&str, Object)], data: &[u8]) -> ObjId {
    let file = stream(doc, extra, data);
    let descriptor = add(
        doc,
        obj(&[("Type", name("FontDescriptor")), (key, Object::Ref(file))]),
    );
    add(
        doc,
        obj(&[
            ("Type", name("Font")),
            ("Subtype", name("Type1")),
            ("BaseFont", name("ABCDEF+Test")),
            ("FontDescriptor", Object::Ref(descriptor)),
        ]),
    )
}

/// The segments of a PFB file.
fn segments(mut data: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    loop {
        assert_eq!(data[0], 0x80);
        if data[1] == 3 {
            assert_eq!(data.len(), 2);
            return out;
        }
        let len = u32::from_le_bytes(data[2..6].try_into().unwrap()) as usize;
        out.push((data[1], data[6..6 + len].to_vec()));
        data = &data[6 + len..];
    }
}

#[test]
fn a_font_program_is_returned_by_its_kind() {
    let mut doc = blank(1);
    let none: &[(&str, Object)] = &[];
    let opentype = [("Subtype", name("OpenType"))];
    for (key, extra, data, format, ext) in [
        (
            "FontFile2",
            none,
            &[0, 1, 0, 0, 9][..],
            FontFormat::Ttf,
            "ttf",
        ),
        ("FontFile2", none, b"truex", FontFormat::Ttf, "ttf"),
        ("FontFile2", none, b"ttcfx", FontFormat::Ttf, "ttc"),
        ("FontFile2", none, b"junk", FontFormat::Ttf, "ttf"),
        ("FontFile3", &opentype[..], b"OTTOx", FontFormat::Otf, "otf"),
        (
            "FontFile3",
            &opentype[..],
            &[1, 0, 4, 1],
            FontFormat::Otf,
            "cff",
        ),
        ("FontFile3", none, &[1, 0, 4, 1], FontFormat::Cff, "cff"),
        ("FontFile3", none, b"junk", FontFormat::Cff, "cff"),
        ("FontFile", none, b"\x80\x01junk", FontFormat::Pfb, "pfb"),
    ] {
        let id = embedded(&mut doc, key, extra, data);
        resources_font(&mut doc, id);
        let entry = doc.fonts(Some(0)).unwrap().remove(0);
        assert_eq!(entry.format, Some(format), "{ext}");
        let got = doc.extract_font(id).unwrap();
        assert_eq!((got.name.as_str(), got.ext), ("Test", ext));
        assert_eq!(got.data, data);
        // By its program stream: no name.
        let got = doc.extract_font(entry.file.unwrap()).unwrap();
        assert_eq!((got.name.as_str(), got.data.as_slice()), ("", data));
    }
}

fn resources_font(doc: &mut Document, id: ObjId) {
    patch(
        doc,
        0,
        &[(
            "Resources",
            obj(&[("Font", obj(&[("F", Object::Ref(id))]))]),
        )],
    );
}

#[test]
fn a_type_1_program_becomes_a_pfb() {
    let clear = b"%!PS-AdobeFont\n/FontName /T def\ncurrentfile eexec\n";
    let binary = [0x9au8, 0x01, 0xfe, 0x30, 0x55];
    let zeros = format!("\n{}cleartomark\n", "0".repeat(64));
    let mut program = clear.to_vec();
    program.extend_from_slice(&binary);
    program.extend_from_slice(zeros.as_bytes());
    program.extend_from_slice(b"00 \0\0\n0");
    let mut doc = blank(1);
    let id = embedded(&mut doc, "FontFile", &[], &program);
    let got = doc.extract_font(id).unwrap();
    assert_eq!(got.ext, "pfb");
    let s = segments(&got.data);
    assert_eq!(s.len(), 3);
    assert_eq!(s[0], (1, clear.to_vec()));
    assert_eq!(s[1].0, 2);
    assert!(s[1].1.starts_with(&binary));
    assert_eq!(s[2].0, 1);
    assert!(s[2].1.ends_with(b"cleartomark"));
    // Its program stream alone, by /Length2.
    let file = stream(
        &mut doc,
        &[("Length1", int(1)), ("Length2", int(1))],
        &program,
    );
    assert_eq!(doc.extract_font(file).unwrap().data, got.data);

    // Hex eexec is made binary; an odd digit is followed by 0.
    let mut hex = b"%!x eexec\r\n9A01 fe\n0".to_vec();
    hex.extend_from_slice(zeros.as_bytes());
    let file = stream(&mut doc, &[], &hex);
    let s = segments(&doc.extract_font(file).unwrap().data);
    assert_eq!(s[1], (2, vec![0x9a, 0x01, 0xfe]));
    // No eexec: one segment of the whole.
    let file = stream(&mut doc, &[], b"%!plain");
    let s = segments(&doc.extract_font(file).unwrap().data);
    assert_eq!(s, [(1, b"%!plain".to_vec())]);
}

#[test]
fn a_font_without_a_program_is_refused() {
    let mut doc = blank(1);
    let plain = font(&mut doc, "Plain");
    let e = doc.extract_font(plain).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert_eq!(e.message(), "font \"Plain\" is not embedded in this PDF");
    let empty = embedded(&mut doc, "FontFile2", &[], b"");
    let e = doc.extract_font(empty).unwrap_err();
    assert_eq!(e.message(), "font \"Test\" has no readable font program");
    let picture = image(&mut doc, 1, 1, &[0], &[]);
    let root = doc
        .trailer()
        .get(b"Root")
        .and_then(Object::as_ref_id)
        .unwrap();
    for id in [picture, root, ObjId::new(99999, 0)] {
        let e = doc.extract_font(id).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{e}");
    }
}
