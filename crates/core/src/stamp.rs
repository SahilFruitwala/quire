//! Place an image on a page (#100): a signature PNG, a logo, the picture
//! in a visible signature.
//!
//! The image is decoded as for images → PDF (D27): JPEG data is passed
//! through, PNG alpha becomes a soft mask, EXIF orientation is applied.
//! It is placed in a rect given in displayed-page coordinates (as
//! [`Document::redact`], D52), upright as the page is shown, either drawn
//! into the page content (the default) or as a `/Stamp` annotation whose
//! appearance draws it.

use crate::content::{Matrix, Op, Rect, closers, concat};
use crate::create::{read_first, stream};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};
use crate::redact::DisplayFrame;

/// How the image fills the rect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageFit {
    /// As large as fits, keeping its aspect ratio, centred.
    #[default]
    Contain,
    /// Stretched to the rect.
    Fill,
}

/// Where the image goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StampMode {
    /// Drawn at the end of the page content.
    #[default]
    Content,
    /// A `/Stamp` annotation (printable) with the image as its appearance.
    Annotation,
}

/// Options for [`Document::place_image`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageStamp {
    pub fit: ImageFit,
    pub mode: StampMode,
    /// 0–1; below 1 an ExtGState sets `/ca` and `/CA`.
    pub opacity: f64,
}

impl Default for ImageStamp {
    fn default() -> Self {
        ImageStamp {
            fit: ImageFit::Contain,
            mode: StampMode::Content,
            opacity: 1.0,
        }
    }
}

/// The image space → unit square map for an EXIF orientation, so the
/// picture shows upright.
pub(crate) fn orientation(o: u8) -> Matrix {
    match o {
        2 => [-1.0, 0.0, 0.0, 1.0, 1.0, 0.0],
        3 => [-1.0, 0.0, 0.0, -1.0, 1.0, 1.0],
        4 => [1.0, 0.0, 0.0, -1.0, 0.0, 1.0],
        5 => [0.0, -1.0, -1.0, 0.0, 1.0, 1.0],
        6 => [0.0, -1.0, 1.0, 0.0, 0.0, 1.0],
        7 => [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
        8 => [0.0, 1.0, -1.0, 0.0, 1.0, 0.0],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

/// A key not yet in `d`, from `prefix` and a number.
fn fresh(d: &Dict, prefix: &str) -> Name {
    let mut n = 0usize;
    loop {
        n = n.saturating_add(1);
        let k = format!("{prefix}{n}");
        if d.get(k.as_bytes()).is_none() {
            return Name::from(k.as_str());
        }
    }
}

/// `res[cat][fresh] = obj`, copying the category in as a direct
/// dictionary so shared resource objects aren't edited.
fn add_resource(doc: &Document, res: &mut Dict, cat: &str, prefix: &str, obj: Object) -> Name {
    let mut d = res
        .get(cat.as_bytes())
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_dict)
        .cloned()
        .unwrap_or_default();
    let name = fresh(&d, prefix);
    d.insert(name.clone(), obj);
    res.insert(Name::from(cat), Object::Dict(d));
    name
}

fn num(v: f64) -> Object {
    Object::Real(v)
}

fn gstate(opacity: f64) -> Object {
    let mut gs = Dict::new();
    gs.insert(Name::from("Type"), Object::Name(Name::from("ExtGState")));
    gs.insert(Name::from("ca"), num(opacity));
    gs.insert(Name::from("CA"), num(opacity));
    Object::Dict(gs)
}

/// The operations that draw `image` with `ctm`, with optional `gs`.
fn draw_ops(image: &Name, gs: Option<&Name>, ctm: &Matrix) -> Vec<Op> {
    let mut ops = vec![Op::new(b"q", vec![])];
    if let Some(g) = gs {
        ops.push(Op::new(b"gs", vec![Object::Name(g.clone())]));
    }
    ops.push(Op::new(b"cm", ctm.iter().map(|v| num(*v)).collect()));
    ops.push(Op::new(b"Do", vec![Object::Name(image.clone())]));
    ops.push(Op::new(b"Q", vec![]));
    ops
}

impl Document {
    /// The image object for `dict`/`data` (and soft mask): one an earlier
    /// [`Document::place_image`] added, when it is still identical, else a
    /// new one. Placing a logo on every page then stores it once (#172).
    fn image_object(
        &mut self,
        dict: Dict,
        data: Vec<u8>,
        smask: Option<(Dict, Vec<u8>)>,
    ) -> Result<ObjId> {
        let data = StreamData::Owned {
            bytes: data,
            encoded: true,
        };
        let mask = smask.map(|(sd, sdata)| stream(sd, sdata));
        let same = |doc: &Document, id: ObjId| -> bool {
            let Ok(Object::Stream(have)) = doc.get(id) else {
                return false;
            };
            if have.data != data {
                return false;
            }
            let mut d = have.dict.clone();
            let have_mask = d.remove(b"SMask");
            if d != dict {
                return false;
            }
            match (have_mask, &mask) {
                (None, None) => true,
                (Some(Object::Ref(m)), Some(want)) => doc.get(m).is_ok_and(|o| o == want),
                _ => false,
            }
        };
        if let Some(&id) = self.placed_images.iter().find(|&&id| same(self, id)) {
            return Ok(id);
        }
        let mut s = Stream { dict, data };
        if let Some(m) = mask {
            let m = self.add(m)?;
            s.dict.insert(Name::from("SMask"), Object::Ref(m));
        }
        let id = self.add(Object::Stream(Box::new(s)))?;
        self.placed_images.push(id);
        Ok(id)
    }

    /// Image `image` as an XObject (stored once, #172), the box it fills
    /// in `rect` under `fit`, and its EXIF orientation.
    pub(crate) fn fitted_image(
        &mut self,
        image: &[u8],
        rect: Rect,
        fit: ImageFit,
    ) -> Result<(ObjId, Rect, u8)> {
        let img = read_first(image, self.limits().max_stream_decoded, self.codecs())?;

        // The displayed box the picture fills.
        let mut r = rect;
        if fit == ImageFit::Contain {
            let dpi = |v: f64| if v.is_finite() && v > 1.0 { v } else { 72.0 };
            let (mut w, mut h) = (
                f64::from(img.w) / dpi(img.dpi.0),
                f64::from(img.h) / dpi(img.dpi.1),
            );
            if img.orient >= 5 {
                std::mem::swap(&mut w, &mut h);
            }
            let s = ((rect.x1 - rect.x0) / w).min((rect.y1 - rect.y0) / h);
            let (bw, bh) = (w * s, h * s);
            let (cx, cy) = ((rect.x0 + rect.x1) / 2.0, (rect.y0 + rect.y1) / 2.0);
            r = Rect::new(cx - bw / 2.0, cy - bh / 2.0, cx + bw / 2.0, cy + bh / 2.0);
        }
        let im = self.image_object(img.dict, img.data, img.smask)?;
        Ok((im, r, img.orient))
    }

    /// Place an image (JPEG, PNG, BMP, GIF, TIFF or WebP, D229) on page `index` (0-based) in `rect`
    /// (displayed-page coordinates, see [`Document::redact`]). Returns the
    /// annotation's object for [`StampMode::Annotation`], else `None`.
    pub fn place_image(
        &mut self,
        index: usize,
        image: &[u8],
        rect: Rect,
        opts: &ImageStamp,
    ) -> Result<Option<ObjId>> {
        let bad = |m: &str| Error::new(ErrorKind::InvalidArgument, m.to_owned());
        if ![rect.x0, rect.y0, rect.x1, rect.y1]
            .iter()
            .all(|v| v.is_finite())
            || rect.x1 - rect.x0 <= 0.0
            || rect.y1 - rect.y0 <= 0.0
        {
            return Err(bad("rect must be finite with a positive width and height"));
        }
        if !(opts.opacity.is_finite() && (0.0..=1.0).contains(&opts.opacity)) {
            return Err(bad("opacity must be between 0 and 1"));
        }
        let pages = self.pages()?;
        let page = pages
            .get(index)
            .ok_or_else(|| bad("page index out of range"))?;
        let (im, r, orient) = self.fitted_image(image, rect, opts.fit)?;
        // Unit square → displayed box, upright: (0,0) is the box's bottom
        // left as shown, (1,0) its bottom right, (0,1) its top left.
        let frame = DisplayFrame::of(self, page);
        let pt = |u: f64, v: f64| {
            let p = frame.to_user(&Rect::new(u, v, u, v));
            (p.x0, p.y0)
        };
        let (o, x, y) = (pt(r.x0, r.y1), pt(r.x1, r.y1), pt(r.x0, r.y0));
        let place = [x.0 - o.0, x.1 - o.1, y.0 - o.0, y.1 - o.1, o.0, o.1];
        let ctm = concat(&orientation(orient), &place);

        match opts.mode {
            StampMode::Content => {
                let mut res = page
                    .dict
                    .get(b"Resources")
                    .and_then(|o| self.resolve(o).ok())
                    .and_then(Object::as_dict)
                    .cloned()
                    .unwrap_or_default();
                let name = add_resource(self, &mut res, "XObject", "QIm", Object::Ref(im));
                let gs = (opts.opacity < 1.0).then(|| {
                    add_resource(self, &mut res, "ExtGState", "QGs", gstate(opts.opacity))
                });
                // The page's content in `q … Q`: a `cm` or clip it sets
                // outside any `q` (Google Docs, pdfkit) must not move or
                // hide the image (as for drawn text, D122).
                let old = self.page_ops(page)?;
                let close = closers(&old);
                let draw = draw_ops(&name, gs.as_ref(), &ctm);
                let mut ops = Vec::with_capacity(
                    old.len()
                        .saturating_add(close.len())
                        .saturating_add(draw.len())
                        .saturating_add(2),
                );
                ops.push(Op::new(b"q", vec![]));
                ops.extend(old);
                ops.extend(close);
                ops.push(Op::new(b"Q", vec![]));
                ops.extend(draw);
                self.set_page_ops(page.id, &ops)?;
                crate::redact::set_resources(self, page.id, res)?;
                Ok(None)
            }
            StampMode::Annotation => {
                let user = frame.to_user(&r);
                let mut res = Dict::new();
                let name = add_resource(self, &mut res, "XObject", "Im", Object::Ref(im));
                let gs = (opts.opacity < 1.0)
                    .then(|| add_resource(self, &mut res, "ExtGState", "Gs", gstate(opts.opacity)));
                let bbox =
                    Object::Array(vec![num(user.x0), num(user.y0), num(user.x1), num(user.y1)]);
                let mut ad = Dict::new();
                ad.insert(Name::from("Type"), Object::Name(Name::from("XObject")));
                ad.insert(Name::from("Subtype"), Object::Name(Name::from("Form")));
                ad.insert(Name::from("BBox"), bbox.clone());
                ad.insert(Name::from("Resources"), Object::Dict(res));
                let ap = self.add(Object::Stream(Box::new(Stream {
                    dict: ad,
                    data: StreamData::Owned {
                        bytes: crate::content::write(&draw_ops(&name, gs.as_ref(), &ctm)),
                        encoded: false,
                    },
                })))?;
                let mut n = Dict::new();
                n.insert(Name::from("N"), Object::Ref(ap));
                let mut annot = Dict::new();
                annot.insert(Name::from("Type"), Object::Name(Name::from("Annot")));
                annot.insert(Name::from("Subtype"), Object::Name(Name::from("Stamp")));
                annot.insert(Name::from("Rect"), bbox);
                annot.insert(Name::from("F"), Object::Integer(4));
                annot.insert(Name::from("P"), Object::Ref(page.id));
                annot.insert(Name::from("AP"), Object::Dict(n));
                if opts.opacity < 1.0 {
                    annot.insert(Name::from("CA"), num(opts.opacity));
                }
                let id = self.add(Object::Dict(annot))?;
                let Object::Dict(pd) = self.get(page.id)? else {
                    return Err(bad("page object is not a dictionary"));
                };
                let mut pd = pd.clone();
                let mut annots = match pd.get(b"Annots").map(|o| self.resolve(o)) {
                    Some(Ok(Object::Array(a))) => a.clone(),
                    _ => Vec::new(),
                };
                annots.push(Object::Ref(id));
                pd.insert(Name::from("Annots"), Object::Array(annots));
                self.set(page.id, Object::Dict(pd));
                Ok(Some(id))
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]
mod tests {
    use super::*;
    use crate::document::OpenOptions;
    use crate::writer::SaveOptions;

    fn doc(page_extra: &str) -> Document {
        let body = "q 0 0 1 rg 0 0 10 10 re f";
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R {page_extra} >>"
            ),
            format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        Document::open(out, OpenOptions::default()).unwrap()
    }

    /// An RGBA PNG, `w × h`, filter 0 rows (CRCs aren't checked).
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut raw = Vec::new();
        for y in 0..h {
            raw.push(0);
            for x in 0..w {
                raw.extend_from_slice(&[(x * 40) as u8, (y * 40) as u8, 0, 128]);
            }
        }
        let chunk = |o: &mut Vec<u8>, k: &[u8], b: &[u8]| {
            o.extend_from_slice(&(b.len() as u32).to_be_bytes());
            o.extend_from_slice(k);
            o.extend_from_slice(b);
            o.extend_from_slice(&[0; 4]);
        };
        let mut o = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut o, b"IHDR", &ihdr);
        chunk(&mut o, b"IDAT", &crate::flate::deflate_zlib(&raw));
        chunk(&mut o, b"IEND", &[]);
        o
    }

    fn ops(d: &Document) -> Vec<Op> {
        d.page_ops(&d.pages().unwrap()[0]).unwrap()
    }

    fn cm(ops: &[Op]) -> Vec<f64> {
        let op = ops.iter().rev().find(|o| o.operator() == b"cm").unwrap();
        (0..6).map(|i| op.num(i).unwrap()).collect()
    }

    #[test]
    fn png_drawn_into_content_with_smask() {
        let mut d = doc("/Resources << >>");
        // 4×2 image into a 40×40 box at the top left: contained, 40×20.
        let r = d
            .place_image(
                0,
                &png(4, 2),
                Rect::new(0.0, 0.0, 40.0, 40.0),
                &ImageStamp::default(),
            )
            .unwrap();
        assert!(r.is_none());
        let ops = ops(&d);
        let names: Vec<&[u8]> = ops.iter().map(Op::operator).collect();
        // The content is wrapped in q … Q, its unbalanced q closed first.
        assert_eq!(names.first(), Some(&&b"q"[..]));
        assert!(
            names.ends_with(&[&b"f"[..], b"Q", b"Q", b"q", b"cm", b"Do", b"Q"]),
            "{names:?}"
        );
        // Displayed y 10..30 is user y 70..90 on a 100 pt tall page.
        assert_eq!(cm(&ops), [40.0, 0.0, 0.0, 20.0, 0.0, 70.0]);
        let saved = d.save(&SaveOptions::default()).unwrap();
        let d = Document::open(saved, OpenOptions::default()).unwrap();
        let page = &d.pages().unwrap()[0];
        let res = d
            .resolve(page.dict.get(b"Resources").unwrap())
            .unwrap()
            .as_dict()
            .unwrap();
        let xo = d
            .resolve(res.get(b"XObject").unwrap())
            .unwrap()
            .as_dict()
            .unwrap();
        let Object::Stream(s) = d.resolve(xo.get(b"QIm1").unwrap()).unwrap() else {
            panic!()
        };
        assert!(s.dict.get(b"SMask").is_some());
    }

    /// Image streams in a saved copy of `d`.
    fn image_count(d: &Document) -> usize {
        let d = Document::open(
            d.save(&SaveOptions::default()).unwrap(),
            OpenOptions::default(),
        )
        .unwrap();
        d.object_ids()
            .into_iter()
            .filter(|id| {
                matches!(d.get(*id), Ok(Object::Stream(s))
                    if s.dict.get(b"Subtype") == Some(&Object::Name(Name::from("Image"))))
            })
            .count()
    }

    #[test]
    fn the_same_image_placed_again_is_stored_once() {
        let mut d = doc("/Resources << >>");
        let r = Rect::new(0.0, 0.0, 40.0, 40.0);
        let ann = ImageStamp {
            mode: StampMode::Annotation,
            ..ImageStamp::default()
        };
        for opts in [ImageStamp::default(), ann, ImageStamp::default()] {
            d.place_image(0, &png(4, 2), r, &opts).unwrap();
        }
        // One image and its soft mask, however often it is placed.
        assert_eq!(image_count(&d), 2);
        // A different picture is a new object.
        d.place_image(0, &png(3, 2), r, &ImageStamp::default())
            .unwrap();
        assert_eq!(image_count(&d), 4);
        // An object edited since it was placed is not reused.
        let id = d.placed_images[0];
        let Ok(Object::Stream(mut s)) = d.get(id).cloned() else {
            panic!()
        };
        s.dict.insert(Name::from("Interpolate"), Object::Bool(true));
        d.set(id, Object::Stream(s));
        d.place_image(0, &png(4, 2), r, &ImageStamp::default())
            .unwrap();
        assert_eq!(image_count(&d), 6);
    }

    #[test]
    fn rotated_pages_show_the_image_upright() {
        let mut d = doc("/Rotate 90");
        let jpg = crate::images::encode_jpeg(&[200; 3 * 4 * 4], 4, 4, 3, 90).unwrap();
        let opts = ImageStamp {
            fit: ImageFit::Fill,
            ..ImageStamp::default()
        };
        d.place_image(0, &jpg, Rect::new(0.0, 0.0, 30.0, 10.0), &opts)
            .unwrap();
        // Shown 100 wide and 200 tall; the box's bottom left (0, 10) is
        // user (10, 0), its right edge runs up the page, its top down x.
        assert_eq!(cm(&ops(&d)), [0.0, 30.0, -10.0, 0.0, 10.0, 0.0]);
    }

    #[test]
    fn stamp_annotation_with_appearance_and_opacity() {
        let mut d = doc("");
        let opts = ImageStamp {
            mode: StampMode::Annotation,
            opacity: 0.5,
            fit: ImageFit::Fill,
        };
        let id = d
            .place_image(0, &png(2, 2), Rect::new(100.0, 20.0, 150.0, 70.0), &opts)
            .unwrap()
            .unwrap();
        let page = &d.pages().unwrap()[0];
        assert!(matches!(page.dict.get(b"Annots"), Some(Object::Array(a)) if a.len() == 1));
        let a = d.get(id).unwrap().as_dict().unwrap().clone();
        assert_eq!(
            a.get(b"Subtype").and_then(Object::as_name),
            Some(&b"Stamp"[..])
        );
        assert_eq!(
            Rect::from_array(a.get(b"Rect")),
            Some(Rect::new(100.0, 30.0, 150.0, 80.0))
        );
        let n = a
            .get(b"AP")
            .and_then(Object::as_dict)
            .and_then(|ap| ap.get(b"N"))
            .unwrap();
        let Object::Stream(s) = d.resolve(n).unwrap() else {
            panic!()
        };
        let body = String::from_utf8(d.decoded(s).unwrap()).unwrap();
        assert!(
            body.contains("/Gs1 gs") && body.contains("/Im1 Do"),
            "{body}"
        );
        // The page content is untouched.
        assert_eq!(ops(&d).len(), 4);
    }

    #[test]
    fn bad_input() {
        let mut d = doc("");
        let r = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert!(
            d.place_image(0, b"not an image", r, &ImageStamp::default())
                .is_err()
        );
        assert!(
            d.place_image(3, &png(1, 1), r, &ImageStamp::default())
                .is_err()
        );
        assert!(
            d.place_image(
                0,
                &png(1, 1),
                Rect::new(0.0, 0.0, 0.0, 5.0),
                &ImageStamp::default()
            )
            .is_err()
        );
        let o = ImageStamp {
            opacity: 2.0,
            ..ImageStamp::default()
        };
        assert!(d.place_image(0, &png(1, 1), r, &o).is_err());
    }
}
