//! Page geometry edits (#134, D121): set page boxes, resize pages with
//! their content, and impose several pages onto one sheet (N-up).
//!
//! Setting boxes and resizing are edits of the open document, through the
//! overlay like the other page operations (D42). Imposing builds a new
//! document, as merge does.

use crate::content::{Matrix, Op, Rect, concat, transform};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result, Warning, WarningCode};
use crate::merge::{MergeInput, merge};
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};
use crate::organize::{own_dict, rebuild_tree, selected};
use crate::pagetree::Page;
use crate::redact::DisplayFrame;

fn invalid(msg: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, msg)
}

/// Largest page side in points (ISO 32000-1 Annex C).
const MAX_SIDE: f64 = 14_400.0;
/// Smallest page side in points (Annex C).
const MIN_SIDE: f64 = 3.0;

fn check_side(v: f64) -> Result<()> {
    if v.is_finite() && (MIN_SIDE..=MAX_SIDE).contains(&v) {
        Ok(())
    } else {
        Err(invalid("page sides must be 3–14400 points"))
    }
}

/// One of a page's five boxes (ISO 32000-1 §14.11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageBox {
    Media,
    Crop,
    Bleed,
    Trim,
    Art,
}

impl PageBox {
    fn key(self) -> &'static str {
        match self {
            PageBox::Media => "MediaBox",
            PageBox::Crop => "CropBox",
            PageBox::Bleed => "BleedBox",
            PageBox::Trim => "TrimBox",
            PageBox::Art => "ArtBox",
        }
    }
}

/// The new size of [`Document::resize_pages`], as the page is shown (after
/// `/Rotate`), in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Resize {
    /// Every page this width and height; content is scaled uniformly to
    /// fit and centred.
    To(f64, f64),
    /// Every page scaled by this factor.
    Scale(f64),
}

/// Options for [`impose`].
#[derive(Debug, Clone, PartialEq)]
pub struct ImposeOptions {
    /// Pages across and down each sheet, 1–16 each.
    pub cols: u32,
    pub rows: u32,
    /// Sheet width and height in points; `None` fits the first page's
    /// displayed size into every cell.
    pub sheet: Option<(f64, f64)>,
    /// Space around the cells and between them, in points.
    pub margin: f64,
    pub gap: f64,
}

impl Default for ImposeOptions {
    fn default() -> Self {
        ImposeOptions {
            cols: 2,
            rows: 1,
            sheet: None,
            margin: 0.0,
            gap: 0.0,
        }
    }
}

fn num(v: f64) -> Object {
    Object::Real(v)
}

fn rect_obj(r: &Rect) -> Object {
    Object::Array(vec![num(r.x0), num(r.y0), num(r.x1), num(r.y1)])
}

fn valid_rect(r: &Rect) -> bool {
    [r.x0, r.y0, r.x1, r.y1].iter().all(|v| v.is_finite()) && r.x1 > r.x0 && r.y1 > r.y0
}

/// Default user space → displayed page, in points with y up and the
/// origin at the displayed page's bottom left: the visible box, turned by
/// `/Rotate` and scaled by `/UserUnit`.
fn display_matrix(f: &DisplayFrame) -> Matrix {
    let c = &f.crop;
    let turn = match f.rotate {
        90 => [0.0, -1.0, 1.0, 0.0, -c.y0, c.x1],
        180 => [-1.0, 0.0, 0.0, -1.0, c.x1, c.y1],
        270 => [0.0, 1.0, -1.0, 0.0, c.y1, -c.x0],
        _ => [1.0, 0.0, 0.0, 1.0, -c.x0, -c.y0],
    };
    concat(&turn, &[f.unit, 0.0, 0.0, f.unit, 0.0, 0.0])
}

/// A stream holding `ops`, Flate-encoded on save.
fn ops_stream(doc: &mut Document, ops: &[Op]) -> Result<ObjId> {
    doc.add(Object::Stream(Box::new(Stream {
        dict: Dict::new(),
        data: StreamData::Owned {
            bytes: crate::content::write(ops),
            encoded: false,
        },
    })))
}

/// Apply `m` to every coordinate an annotation holds: `/Rect` and the
/// point lists of markup, lines, ink and polygons. Appearance streams are
/// mapped onto `/Rect`, so they follow.
fn transform_annot(d: &mut Dict, m: &Matrix) {
    let k = m[0].abs().max(m[1].abs());
    for (key, v) in d.iter_mut() {
        match key.as_bytes() {
            b"Rect" => {
                if let Some(r) = Rect::from_array(Some(v)) {
                    *v = rect_obj(&r.transform(m));
                }
            }
            b"QuadPoints" | b"Vertices" | b"L" | b"CL" => points(v, m),
            b"InkList" => {
                if let Object::Array(strokes) = v {
                    for s in strokes {
                        points(s, m);
                    }
                }
            }
            // Differences between /Rect and the drawn shape: scaled only.
            b"RD" => {
                if let Object::Array(a) = v {
                    for x in a.iter_mut() {
                        if let Some(n) = crate::content::number(x) {
                            *x = num(n * k);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Transform a flat `[x1 y1 x2 y2 …]` array of points.
fn points(v: &mut Object, m: &Matrix) {
    let Object::Array(a) = v else { return };
    let n: Vec<f64> = a.iter().filter_map(crate::content::number).collect();
    if n.len() != a.len() || !n.len().is_multiple_of(2) {
        return;
    }
    *a = n
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|[x, y]| {
            let (x, y) = transform(m, *x, *y);
            [num(x), num(y)]
        })
        .collect();
}

/// The references in a page's `/Contents`, a stream or an array of them.
fn content_refs(doc: &Document, page: &Page) -> Option<Vec<Object>> {
    match page.dict.get(b"Contents")? {
        o @ Object::Ref(_) => match doc.resolve(o).ok()? {
            Object::Array(a) => Some(a.clone()),
            Object::Stream(_) => Some(vec![o.clone()]),
            _ => None,
        },
        Object::Array(a) => Some(a.clone()),
        _ => None,
    }
}

/// A page's content as a form XObject over `bbox`, with the page's
/// resources. One content stream is copied still encoded; several are
/// decoded and joined. `None` when they can't be decoded.
fn page_form(doc: &Document, page: &Page, bbox: &Rect) -> Option<Stream> {
    let streams = content_refs(doc, page).unwrap_or_default();
    let mut dict = Dict::new();
    let data = match streams.as_slice() {
        [one] => match doc.resolve(one).ok()? {
            Object::Stream(s) => {
                for key in [&b"Filter"[..], b"DecodeParms", b"Length"] {
                    if let Some(v) = s.dict.get(key) {
                        dict.insert(Name::new(key), v.clone());
                    }
                }
                s.data.clone()
            }
            _ => return None,
        },
        _ => StreamData::Owned {
            bytes: doc.page_content(page).ok()?,
            encoded: false,
        },
    };
    dict.insert(Name::from("Type"), Object::Name(Name::from("XObject")));
    dict.insert(Name::from("Subtype"), Object::Name(Name::from("Form")));
    dict.insert(Name::from("BBox"), rect_obj(bbox));
    if let Some(r) = page.dict.get(b"Resources") {
        dict.insert(Name::from("Resources"), r.clone());
    }
    Some(Stream { dict, data })
}

impl Document {
    /// Set box `kind` of the pages at 0-based `pages` to `rect` (default
    /// user space), or remove it with `None`. The media box can't be
    /// removed. A removed crop box that a page would still inherit is set
    /// to the media box instead, which shows the same.
    pub fn set_page_box(
        &mut self,
        pages: &[usize],
        kind: PageBox,
        rect: Option<Rect>,
    ) -> Result<()> {
        if let Some(r) = &rect
            && !valid_rect(r)
        {
            return Err(invalid(
                "box must be finite with a positive width and height",
            ));
        }
        if rect.is_none() && kind == PageBox::Media {
            return Err(invalid("the media box can't be removed"));
        }
        for page in selected(self, pages)? {
            let mut d = own_dict(self, &page);
            let key = kind.key();
            match &rect {
                Some(r) => {
                    d.insert(Name::from(key), rect_obj(r));
                }
                None => {
                    d.remove(key.as_bytes());
                    if kind == PageBox::Crop
                        && page.dict.get(b"CropBox").is_some()
                        && let Some(m) = page.dict.get(b"MediaBox").cloned()
                    {
                        d.insert(Name::from(key), m);
                    }
                }
            }
            self.set(page.id, Object::Dict(d));
        }
        Ok(())
    }

    /// Resize the pages at 0-based `pages` with their content. Content is
    /// scaled uniformly and centred on the new size (wrapped in `q … cm …
    /// Q`, the original streams kept as they are); annotations and the
    /// bleed, trim and art boxes are moved with it. The page gets a media
    /// box of the new size and no crop box, and `/UserUnit` is folded into
    /// the scale. `/Rotate` is kept, so `To` sizes are as shown.
    ///
    /// Destinations that name a position on a resized page keep their old
    /// coordinates. Content that pops more graphics states than it pushes
    /// (invalid) can undo the scaling for what follows.
    pub fn resize_pages(&mut self, pages: &[usize], size: Resize) -> Result<()> {
        match size {
            Resize::To(w, h) => {
                check_side(w)?;
                check_side(h)?;
            }
            Resize::Scale(s) => {
                if !s.is_finite() || s <= 0.0 {
                    return Err(invalid("scale must be a positive number"));
                }
            }
        }
        for page in selected(self, pages)? {
            let frame = DisplayFrame::of(self, &page);
            let (sw, sh) = frame.size();
            let (w, h) = match size {
                Resize::To(w, h) => (w, h),
                Resize::Scale(s) => (sw * s, sh * s),
            };
            check_side(w)?;
            check_side(h)?;
            // Box space: the displayed size turned back by /Rotate.
            let (bw, bh) = if frame.rotate % 180 == 0 {
                (w, h)
            } else {
                (h, w)
            };
            let (vw, vh) = (
                (frame.crop.x1 - frame.crop.x0) * frame.unit,
                (frame.crop.y1 - frame.crop.y0) * frame.unit,
            );
            let s = (bw / vw).min(bh / vh);
            let k = frame.unit * s;
            let m: Matrix = [
                k,
                0.0,
                0.0,
                k,
                (bw - vw * s) / 2.0 - frame.crop.x0 * k,
                (bh - vh * s) / 2.0 - frame.crop.y0 * k,
            ];
            let media = Rect::new(0.0, 0.0, bw, bh);
            let mut d = own_dict(self, &page);
            // The content becomes a form XObject drawn through the new
            // matrix: patterns are placed in the default space of the
            // stream that uses them (§8.7.3), so a `cm` around the page's own
            // content wouldn't scale them; a form's do follow. It also keeps
            // a stray `Q` in the content from undoing the scale.
            let cm = Op::new(b"cm", m.iter().map(|v| num(*v)).collect());
            match page_form(self, &page, &frame.crop) {
                Some(form) => {
                    let xo = self.add(Object::Stream(Box::new(form)))?;
                    let content = ops_stream(
                        self,
                        &[
                            Op::new(b"q", Vec::new()),
                            cm,
                            Op::new(b"Do", vec![Object::Name(Name::from("QPage"))]),
                            Op::new(b"Q", Vec::new()),
                        ],
                    )?;
                    let mut xobjects = Dict::new();
                    xobjects.insert(Name::from("QPage"), Object::Ref(xo));
                    let mut res = Dict::new();
                    res.insert(Name::from("XObject"), Object::Dict(xobjects));
                    d.insert(Name::from("Resources"), Object::Dict(res));
                    d.insert(Name::from("Contents"), Object::Ref(content));
                }
                // Content that can't be decoded: wrapped as it is, `[q cm]
                // original… [Q]` (patterns then keep their size).
                None => {
                    let open = ops_stream(self, &[Op::new(b"q", Vec::new()), cm])?;
                    let close = ops_stream(self, &[Op::new(b"Q", Vec::new())])?;
                    let mut contents = vec![Object::Ref(open)];
                    if let Some(a) = content_refs(self, &page) {
                        contents.extend(a);
                    }
                    contents.push(Object::Ref(close));
                    d.insert(Name::from("Contents"), Object::Array(contents));
                }
            }
            d.insert(Name::from("MediaBox"), rect_obj(&media));
            d.remove(b"CropBox");
            d.remove(b"UserUnit");
            for key in ["BleedBox", "TrimBox", "ArtBox"] {
                let r = Rect::from_array(page.dict.get(key.as_bytes()));
                if let Some(r) = r.and_then(|r| r.transform(&m).intersect(&media)) {
                    d.insert(Name::from(key), rect_obj(&r));
                }
            }
            // Annotations, each in place (a direct one in the array).
            if let Some(annots) = page.dict.get(b"Annots") {
                let mut list = match self.resolve(annots)? {
                    Object::Array(a) => a.clone(),
                    _ => Vec::new(),
                };
                for a in list.iter_mut() {
                    match a {
                        Object::Ref(id) => {
                            let id = *id;
                            if let Ok(Object::Dict(ad)) = self.get(id) {
                                let mut ad = ad.clone();
                                transform_annot(&mut ad, &m);
                                self.set(id, Object::Dict(ad));
                            }
                        }
                        Object::Dict(ad) => transform_annot(ad, &m),
                        _ => {}
                    }
                }
                d.insert(Name::from("Annots"), Object::Array(list));
            }
            self.set(page.id, Object::Dict(d));
        }
        Ok(())
    }
}

/// Lay the pages at 0-based `pages` of `src` (all when `None`) onto sheets,
/// `cols` × `rows` per sheet in reading order, each scaled uniformly into
/// its cell and centred, as it is shown (`/Rotate`, `/UserUnit`). Returns a
/// new document; `src` is unchanged.
///
/// Each page becomes a form XObject drawn on its sheet. Destinations that
/// led to a page lead to its sheet. Annotations, form fields and tagging
/// aren't carried (a form XObject can't hold them); a warning counts the
/// annotations left out.
pub fn impose(src: &Document, pages: Option<&[usize]>, opts: &ImposeOptions) -> Result<Document> {
    if !(1..=16).contains(&opts.cols) || !(1..=16).contains(&opts.rows) {
        return Err(invalid("cols and rows must be 1–16"));
    }
    for v in [opts.margin, opts.gap] {
        if !v.is_finite() || v < 0.0 {
            return Err(invalid("margin and gap must be non-negative numbers"));
        }
    }
    let mut out = merge(&[MergeInput { doc: src, pages }])?;
    let originals = out.page_tree()?.pages.clone();
    let (cols, rows) = (opts.cols as usize, opts.rows as usize);
    let (fc, fr) = (f64::from(opts.cols), f64::from(opts.rows));
    let gaps = |n: f64| opts.margin * 2.0 + opts.gap * (n - 1.0);
    let (sheet_w, sheet_h) = match opts.sheet {
        Some(s) => s,
        None => {
            let (w, h) = originals
                .first()
                .map_or((612.0, 792.0), |p| DisplayFrame::of(&out, p).size());
            (w * fc + gaps(fc), h * fr + gaps(fr))
        }
    };
    check_side(sheet_w)?;
    check_side(sheet_h)?;
    let (cw, ch) = ((sheet_w - gaps(fc)) / fc, (sheet_h - gaps(fr)) / fr);
    if cw <= 0.0 || ch <= 0.0 {
        return Err(invalid("margin and gap leave no room for the pages"));
    }

    let mut sheets = Vec::new();
    let mut sheet_of: Vec<(ObjId, ObjId)> = Vec::new();
    let mut dropped = 0usize;
    let mut unreadable = 0usize;
    for chunk in originals.chunks(cols.saturating_mul(rows)) {
        let sheet = out.add(Object::Null)?;
        let mut xobjects = Dict::new();
        let mut ops = Vec::new();
        for (i, page) in chunk.iter().enumerate() {
            if let Some(Object::Array(a)) =
                page.dict.get(b"Annots").and_then(|a| out.resolve(a).ok())
            {
                dropped = dropped.saturating_add(a.len());
            }
            let frame = DisplayFrame::of(&out, page);
            let mut form = match page_form(&out, page, &frame.crop) {
                Some(f) => f,
                None => {
                    unreadable = unreadable.saturating_add(1);
                    let mut f = page_form(
                        &out,
                        &Page {
                            id: page.id,
                            dict: Dict::new(),
                        },
                        &frame.crop,
                    )
                    .ok_or_else(|| invalid("page form"))?;
                    f.dict.remove(b"Resources");
                    f
                }
            };
            if let Some(g) = page.dict.get(b"Group") {
                form.dict.insert(Name::from("Group"), g.clone());
            }
            let xo = out.add(Object::Stream(Box::new(form)))?;
            let name = format!("P{}", i.saturating_add(1));
            xobjects.insert(Name::from(name.as_str()), Object::Ref(xo));
            // Cell i, reading order, origin at the sheet's bottom left.
            let (r, c) = (
                i.checked_div(cols).unwrap_or(0) as f64,
                i.checked_rem(cols).unwrap_or(0) as f64,
            );
            let x = opts.margin + c * (cw + opts.gap);
            let y = sheet_h - opts.margin - (r + 1.0) * ch - r * opts.gap;
            let (pw, ph) = frame.size();
            let s = (cw / pw).min(ch / ph);
            let place: Matrix = [
                s,
                0.0,
                0.0,
                s,
                x + (cw - pw * s) / 2.0,
                y + (ch - ph * s) / 2.0,
            ];
            let m = concat(&display_matrix(&frame), &place);
            ops.push(Op::new(b"q", Vec::new()));
            ops.push(Op::new(b"cm", m.iter().map(|v| num(*v)).collect()));
            ops.push(Op::new(
                b"Do",
                vec![Object::Name(Name::from(name.as_str()))],
            ));
            ops.push(Op::new(b"Q", Vec::new()));
            sheet_of.push((page.id, sheet));
        }
        let content = ops_stream(&mut out, &ops)?;
        let mut res = Dict::new();
        res.insert(Name::from("XObject"), Object::Dict(xobjects));
        let mut d = Dict::new();
        d.insert(Name::from("Type"), Object::Name(Name::from("Page")));
        d.insert(
            Name::from("MediaBox"),
            rect_obj(&Rect::new(0.0, 0.0, sheet_w, sheet_h)),
        );
        d.insert(Name::from("Resources"), Object::Dict(res));
        d.insert(Name::from("Contents"), Object::Ref(content));
        out.set(sheet, Object::Dict(d.clone()));
        sheets.push(Page { id: sheet, dict: d });
    }
    rebuild_tree(&mut out, &sheets)?;
    for p in &originals {
        out.set(p.id, Object::Null);
    }
    retarget(&mut out, &sheet_of)?;
    // Fields, tagging and their widgets didn't come along.
    let mut cat = out.catalog()?.clone();
    for key in [&b"AcroForm"[..], b"StructTreeRoot", b"MarkInfo"] {
        cat.remove(key);
    }
    out.set_catalog(cat);
    if unreadable > 0 {
        out.warn(Warning::about(
            WarningCode::UnreadableObject,
            None,
            format!("{unreadable} page(s) with content that can't be decoded drawn empty"),
        ))?;
    }
    if dropped > 0 {
        out.warn(Warning::about(
            WarningCode::DroppedAnnotations,
            None,
            format!("{dropped} annotation(s) not carried onto the sheets"),
        ))?;
    }
    Ok(out)
}

/// Point every explicit destination (`[page /Kind …]`) whose page is in
/// `map` at that page's sheet, shown whole (`/Fit`).
fn retarget(doc: &mut Document, map: &[(ObjId, ObjId)]) -> Result<()> {
    fn walk(o: &mut Object, map: &[(ObjId, ObjId)]) -> bool {
        match o {
            Object::Array(a) => {
                if let (Some(Object::Ref(p)), Some(Object::Name(_))) = (a.first(), a.get(1))
                    && let Some((_, sheet)) = map.iter().find(|(old, _)| old == p)
                {
                    *a = vec![Object::Ref(*sheet), Object::Name(Name::from("Fit"))];
                    return true;
                }
                let mut changed = false;
                for x in a.iter_mut() {
                    changed |= walk(x, map);
                }
                changed
            }
            Object::Dict(d) => {
                let mut changed = false;
                for (_, v) in d.iter_mut() {
                    changed |= walk(v, map);
                }
                changed
            }
            _ => false,
        }
    }
    for id in doc.object_ids() {
        let Ok(o) = doc.get(id) else { continue };
        if matches!(o, Object::Stream(_)) {
            continue;
        }
        let mut o = o.clone();
        if walk(&mut o, map) {
            doc.set(id, o);
        }
    }
    let mut cat = doc.catalog()?.clone();
    let mut c = Object::Dict(cat.clone());
    if walk(&mut c, map)
        && let Object::Dict(d) = c
    {
        cat = d;
        doc.set_catalog(cat);
    }
    Ok(())
}
