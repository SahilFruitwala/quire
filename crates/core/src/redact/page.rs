//! Whole-page redaction (#98): text, images and line art in the page's
//! content and in every form XObject a rect touches, then annotations,
//! widgets and links, then the black boxes.
//!
//! A touched form is redacted as a copy (new object, new resource name,
//! its own direct `/Resources`), so other pages and other draws of the
//! same form keep the original. A form that can't be redacted safely
//! (undecodable content, nested too deep, a cycle) is removed from the
//! stream that draws it.

use std::collections::HashSet;

use super::image::{ImageRedaction, image_pass};
use super::line_art::{LineArtRedaction, line_art_pass};
use super::{Removed, Target, TextRedaction, add_xobject, set_resources, shared, tags, text_pass};
use crate::content::{
    GraphicsState, MAX_FORM_DEPTH, Op, Rect, closers, concat, matrix_of, parse, write,
};
use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};
use crate::pagetree::Page;

/// Options for [`redact_page`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RedactOptions {
    /// Draw a filled box over each rect, in this DeviceRGB colour.
    /// `None` leaves the areas blank.
    pub fill: Option<[f64; 3]>,
}

impl Default for RedactOptions {
    fn default() -> Self {
        RedactOptions {
            fill: Some([0.0, 0.0, 0.0]),
        }
    }
}

/// What [`redact_page`] did. More counts may be added.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Redaction {
    pub text: TextRedaction,
    pub images: ImageRedaction,
    pub line_art: LineArtRedaction,
    /// Form XObjects redacted as copies.
    pub forms_copied: usize,
    /// Form XObjects removed because they couldn't be redacted.
    pub forms_removed: usize,
    /// Annotations removed (links, widgets and popups included).
    pub annotations: usize,
    /// Form fields removed with their widgets.
    pub fields: usize,
    /// Objects that couldn't be read (undecodable content, a broken
    /// reference, nesting too deep) while deciding what of the removed
    /// content's resources may leave the file (D234).
    pub unreadable: usize,
    /// Resource entries kept only because content that couldn't be read
    /// might use them: each may hold a removed original, such as a font
    /// of redacted text or the unredacted image (D234). Zero when nothing
    /// was left behind for that reason.
    pub kept_unreadable: usize,
}

impl Redaction {
    /// Marked content is counted by [`Removed`], over all the passes.
    fn add_text(&mut self, r: TextRedaction) {
        self.text.glyphs = self.text.glyphs.saturating_add(r.glyphs);
    }

    fn add_images(&mut self, r: ImageRedaction) {
        self.images.painted = self.images.painted.saturating_add(r.painted);
        self.images.removed = self.images.removed.saturating_add(r.removed);
    }

    fn add_line_art(&mut self, r: LineArtRedaction) {
        self.line_art.paths = self.line_art.paths.saturating_add(r.paths);
        self.line_art.shadings = self.line_art.shadings.saturating_add(r.shadings);
    }
}

fn touches(b: &Rect, rects: &[Rect]) -> bool {
    rects.iter().any(|r| b.intersect(r).is_some())
}

/// Redact one stream and the forms it draws. Returns whether `t` changed.
fn redact_stream(
    doc: &mut Document,
    t: &mut Target,
    rects: &[Rect],
    depth: usize,
    active: &mut HashSet<ObjId>,
    rep: &mut Redaction,
    removed: &mut Removed,
) -> Result<bool> {
    let mut changed = false;
    let glyphs_before = rep.text.glyphs;
    let spans_before = removed.spans;
    if let Some((ops, r)) = text_pass(doc, t, rects, removed)? {
        t.ops = ops;
        rep.add_text(r);
        changed = true;
    }
    let r = image_pass(doc, t, rects, removed)?;
    if r != ImageRedaction::default() {
        rep.add_images(r);
        changed = true;
    }
    let r = line_art_pass(doc, t, rects, removed)?;
    if r != LineArtRedaction::default() {
        rep.add_line_art(r);
        changed = true;
    }

    // Forms drawn by this stream that a rect touches, with the state
    // their content starts under.
    let xobjects = t.sub(doc, b"XObject");
    let mut forms: Vec<(usize, ObjId, GraphicsState)> = Vec::new();
    t.walk(doc, &mut |v| {
        if v.location.form.is_some()
            || v.op.operator() != b"Do"
            || doc.spend(rects.len() as u64).is_err()
        {
            return;
        }
        let Some(Object::Name(n)) = v.op.operands().first() else {
            return;
        };
        let Some(Object::Ref(id)) = xobjects.as_ref().and_then(|x| x.get(n.as_bytes())) else {
            return;
        };
        let Ok(Object::Stream(s)) = doc.get(*id) else {
            return;
        };
        if s.dict.get(b"Subtype").and_then(Object::as_name) != Some(b"Form") {
            return;
        }
        let mut inner = v.state.clone();
        inner.ctm = concat(&matrix_of(s.dict.get(b"Matrix")), &inner.ctm);
        let bounds = match Rect::from_array(s.dict.get(b"BBox")) {
            Some(b) => {
                let b = b.transform(&inner.ctm);
                inner.clip = match inner.clip {
                    None => Some(b),
                    Some(c) => c.intersect(&b),
                };
                inner.clip
            }
            None => inner.clip,
        };
        // No bounds at all: assume it covers the page.
        if bounds.is_none_or(|b| touches(&b, rects)) {
            forms.push((v.location.index, *id, inner));
        }
    })?;

    // The `Do`s to rewrite (with the copy's name) or drop.
    let mut outcomes: Vec<(usize, Option<Name>)> = Vec::new();
    for (index, id, start) in forms {
        match redact_form(doc, t, id, start, rects, depth, active, rep, removed)? {
            FormOutcome::Unchanged => {}
            FormOutcome::Copy(name, copy) => {
                removed.replaced.insert(id, Some(copy));
                outcomes.push((index, Some(name)));
                rep.forms_copied = rep.forms_copied.saturating_add(1);
            }
            FormOutcome::Remove => {
                removed.replaced.insert(id, None);
                outcomes.push((index, None));
                rep.forms_removed = rep.forms_removed.saturating_add(1);
            }
        }
    }
    if !outcomes.is_empty() {
        changed = true;
        removed.hit(doc, t, &|i| outcomes.iter().any(|o| o.0 == i));
    }
    let mut drop: HashSet<usize> = HashSet::new();
    for (index, name) in outcomes {
        match (name, t.ops.get_mut(index)) {
            (Some(name), Some(slot)) => *slot = Op::new(b"Do", vec![Object::Name(name)]),
            (None, _) => {
                drop.insert(index);
            }
            (Some(_), None) => {}
        }
    }
    if !drop.is_empty() {
        let ops = std::mem::take(&mut t.ops);
        t.ops = ops
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !drop.contains(i))
            .map(|(_, op)| op)
            .collect();
    }
    if changed {
        // Text removed here or in a form that shares these resources: the
        // fonts it drew with may be unused now (D217).
        let text_gone = rep.text.glyphs > glyphs_before || removed.spans > spans_before;
        t.drop_unseen_patterns(doc, depth == 0);
        t.prune_resources(doc, text_gone, &mut removed.unread)?;
    }
    Ok(changed)
}

enum FormOutcome {
    Unchanged,
    /// The copy's resource name and object.
    Copy(Name, ObjId),
    Remove,
}

/// Redact a copy of form `id` drawn by `t` under `start`.
#[allow(clippy::too_many_arguments)]
fn redact_form(
    doc: &mut Document,
    t: &mut Target,
    id: ObjId,
    start: GraphicsState,
    rects: &[Rect],
    depth: usize,
    active: &mut HashSet<ObjId>,
    rep: &mut Redaction,
    removed: &mut Removed,
) -> Result<FormOutcome> {
    if depth >= MAX_FORM_DEPTH || active.contains(&id) {
        // All of its content goes.
        if let Ok(Object::Stream(s)) = doc.get(id)
            && let Ok(content) = doc.decoded(s)
        {
            let mut gone = Target {
                ops: parse(&content),
                res: Dict::new(),
                start,
            };
            let parents = removed.streams.clone();
            removed.streams = form_streams(&parents, id, &s.dict);
            removed.hit(doc, &mut gone, &|_| true);
            removed.streams = parents;
        }
        return Ok(FormOutcome::Remove);
    }
    let Ok(Object::Stream(s)) = doc.get(id) else {
        return Ok(FormOutcome::Remove);
    };
    let s = s.clone();
    let Ok(content) = doc.decoded(&s) else {
        return Ok(FormOutcome::Remove);
    };
    let res = s
        .dict
        .get(b"Resources")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_dict)
        .cloned()
        .unwrap_or_else(|| t.res.clone());
    let mut sub = Target {
        ops: parse(&content),
        res,
        start,
    };
    active.insert(id);
    let parents = removed.streams.clone();
    removed.streams = form_streams(&parents, id, &s.dict);
    let changed = redact_stream(
        doc,
        &mut sub,
        rects,
        depth.saturating_add(1),
        active,
        rep,
        removed,
    );
    removed.streams = parents;
    active.remove(&id);
    if !changed? {
        return Ok(FormOutcome::Unchanged);
    }
    // The copy's resources start as a copy of the stream's when the form
    // has none of its own, and then still list the fonts that stream drew
    // with and a redaction removed (D217): keep the ones the copy uses.
    if s.dict.get(b"Resources").is_none() {
        sub.prune_resources(doc, true, &mut removed.unread)?;
    }
    let mut dict = s.dict.clone();
    for k in [&b"Filter"[..], b"DecodeParms", b"Length", b"DL"] {
        dict.remove(k);
    }
    dict.insert(Name::from("Resources"), Object::Dict(sub.res));
    let copy = doc.add(Object::Stream(Box::new(Stream {
        dict,
        data: StreamData::Owned {
            bytes: write(&sub.ops),
            encoded: false,
        },
    })))?;
    Ok(FormOutcome::Copy(add_xobject(doc, &mut t.res, copy), copy))
}

/// The streams the MCIDs in form `id` count for: the form's, and, when it
/// has no `/StructParents` of its own, those of what draws it too. A page's
/// content moved into a form (D121) keeps the page's key.
fn form_streams(parents: &[Option<ObjId>], id: ObjId, dict: &Dict) -> Vec<Option<ObjId>> {
    let mut out = vec![Some(id)];
    if dict.get(b"StructParents").is_none() {
        out.extend_from_slice(parents);
    }
    out
}

fn num(v: f64) -> Object {
    Object::Real(v)
}

/// Remove the annotations whose `/Rect` touches a rect, the popups that
/// belong to them, and the form fields of removed widgets. Returns
/// `(annotations, fields)` removed.
fn remove_annotations(
    doc: &mut Document,
    page: ObjId,
    rects: &[Rect],
    removed: &mut Removed,
) -> Result<(usize, usize)> {
    let Object::Dict(pd) = doc.get(page)? else {
        return Ok((0, 0));
    };
    let mut pd = pd.clone();
    let Some(Object::Array(annots)) = pd.get(b"Annots").and_then(|o| doc.resolve(o).ok()).cloned()
    else {
        return Ok((0, 0));
    };
    let dict_of = |doc: &Document, o: &Object| -> Option<Dict> {
        doc.resolve(o).ok().and_then(Object::as_dict).cloned()
    };
    let mut gone: HashSet<usize> = HashSet::new();
    let mut gone_ids: HashSet<ObjId> = HashSet::new();
    let mut widgets: Vec<ObjId> = Vec::new();
    for (i, o) in annots.iter().enumerate() {
        let Some(d) = dict_of(doc, o) else { continue };
        let rect = d
            .get(b"Rect")
            .and_then(|r| doc.resolve(r).ok())
            .and_then(|r| Rect::from_array(Some(r)));
        if rect.is_some_and(|r| touches(&r, rects)) {
            gone.insert(i);
            if let Some(id) = o.as_ref_id() {
                gone_ids.insert(id);
                if d.get(b"Subtype").and_then(Object::as_name) == Some(b"Widget") {
                    widgets.push(id);
                }
            }
            if let Some(p) = d.get(b"Popup").and_then(Object::as_ref_id) {
                gone_ids.insert(p);
            }
        }
    }
    // Popups of removed annotations, by either link.
    for (i, o) in annots.iter().enumerate() {
        let parent = dict_of(doc, o)
            .and_then(|d| d.get(b"Parent").and_then(Object::as_ref_id))
            .is_some_and(|p| gone_ids.contains(&p));
        if parent || o.as_ref_id().is_some_and(|id| gone_ids.contains(&id)) {
            gone.insert(i);
        }
    }
    if gone.is_empty() {
        return Ok((0, 0));
    }
    // Structure elements refer to annotations by `/OBJR` (Table 325).
    removed
        .replaced
        .extend(gone_ids.iter().map(|id| (*id, None)));
    let keep: Vec<Object> = annots
        .iter()
        .enumerate()
        .filter(|(i, _)| !gone.contains(i))
        .map(|(_, o)| o.clone())
        .collect();
    if keep.is_empty() {
        pd.remove(b"Annots");
    } else {
        pd.insert(Name::from("Annots"), Object::Array(keep));
    }
    doc.set(page, Object::Dict(pd));
    if !widgets.is_empty() {
        doc.prune_fields(&widgets)?;
        drop_from_calculation_order(doc, &widgets)?;
    }
    Ok((gone.len(), widgets.len()))
}

/// Drop removed fields from `/AcroForm /CO`, so their values aren't
/// written through it.
fn drop_from_calculation_order(doc: &mut Document, fields: &[ObjId]) -> Result<()> {
    let Some(root) = doc.trailer().get(b"Root").and_then(Object::as_ref_id) else {
        return Ok(());
    };
    let cat = doc.catalog()?.clone();
    let (acro_id, mut acro) = match cat.get(b"AcroForm") {
        Some(Object::Ref(id)) => match doc.get(*id)? {
            Object::Dict(d) => (Some(*id), d.clone()),
            _ => return Ok(()),
        },
        Some(Object::Dict(d)) => (None, d.clone()),
        _ => return Ok(()),
    };
    let Some(Object::Array(co)) = acro.get(b"CO").and_then(|o| doc.resolve(o).ok()).cloned() else {
        return Ok(());
    };
    // A field is gone when it or any ancestor was a removed widget.
    let removed = |doc: &Document, o: &Object| -> bool {
        let mut at = o.as_ref_id();
        for _ in 0..MAX_FORM_DEPTH {
            let Some(id) = at else { return false };
            if fields.contains(&id) {
                return true;
            }
            at = doc
                .get(id)
                .ok()
                .and_then(Object::as_dict)
                .and_then(|d| d.get(b"Parent"))
                .and_then(Object::as_ref_id);
        }
        false
    };
    let keep: Vec<Object> = co.iter().filter(|o| !removed(doc, o)).cloned().collect();
    if keep.len() == co.len() {
        return Ok(());
    }
    acro.insert(Name::from("CO"), Object::Array(keep));
    match acro_id {
        Some(id) => doc.set(id, Object::Dict(acro)),
        None => {
            let mut cat = cat;
            cat.insert(Name::from("AcroForm"), Object::Dict(acro));
            doc.set(root, Object::Dict(cat));
        }
    }
    Ok(())
}

/// Redact everything under `rects` (default user space) on `page`: text,
/// image pixels and line art in its content and in the forms it draws;
/// annotations, links and form widgets whose `/Rect` touches a rect (with
/// their fields); then a filled box over each rect (`opts.fill`).
///
/// What repeats removed content goes too (D218): the text keys of the
/// marked content and structure elements it belongs to, and the page's
/// `/Thumb`.
///
/// An error leaves the page partly redacted at most: don't save then.
pub fn redact_page(
    doc: &mut Document,
    page: &Page,
    rects: &[Rect],
    opts: &RedactOptions,
) -> Result<Redaction> {
    doc.in_operation(|doc| redact_page_within(doc, page, rects, opts))
}

fn redact_page_within(
    doc: &mut Document,
    page: &Page,
    rects: &[Rect],
    opts: &RedactOptions,
) -> Result<Redaction> {
    let mut rep = Redaction::default();
    if rects.is_empty() {
        return Ok(rep);
    }
    let mut t = Target::of_page(doc, page)?;
    let mut removed = Removed::new();
    let changed = redact_stream(
        doc,
        &mut t,
        rects,
        0,
        &mut HashSet::new(),
        &mut rep,
        &mut removed,
    )?;
    // Spans that lost their keys for text, pixels, line art or a form.
    rep.text.marked_content = removed.spans;
    // Read before the page is rewritten (D222).
    let used = shared::used(doc, page.id)?;
    if changed || opts.fill.is_some() {
        let mut ops = t.ops;
        if let Some([r, g, b]) = opts.fill {
            // The content runs inside q … Q, so a `cm` (or any other state)
            // it leaves set at the top level doesn't move the boxes.
            let close = closers(&ops);
            ops.insert(0, Op::new(b"q", vec![]));
            ops.extend(close);
            ops.push(Op::new(b"Q", vec![]));
            ops.push(Op::new(b"q", vec![]));
            ops.push(Op::new(b"rg", vec![num(r), num(g), num(b)]));
            for rect in rects {
                ops.push(Op::new(
                    b"re",
                    vec![
                        num(rect.x0),
                        num(rect.y0),
                        num(rect.x1 - rect.x0),
                        num(rect.y1 - rect.y0),
                    ],
                ));
            }
            ops.push(Op::new(b"f", vec![]));
            ops.push(Op::new(b"Q", vec![]));
        }
        doc.set_page_ops(page.id, &ops)?;
        if changed {
            set_resources(doc, page.id, t.res)?;
        }
    }
    let (annots, fields) = remove_annotations(doc, page.id, rects, &mut removed)?;
    rep.annotations = annots;
    rep.fields = fields;
    tags::finish(doc, page.id, &removed)?;
    if changed || annots > 0 {
        shared::prune(doc, used, &mut removed.unread)?;
    }
    rep.unreadable = removed.unread.objects.len();
    rep.kept_unreadable = removed.unread.kept;
    Ok(rep)
}

/// The page size used when `/MediaBox` is missing or unusable: US Letter.
pub(crate) const LETTER: Rect = Rect {
    x0: 0.0,
    y0: 0.0,
    x1: 612.0,
    y1: 792.0,
};

/// Whether `r` has positive width and height.
pub(crate) fn has_area(r: &Rect) -> bool {
    r.x1 > r.x0 && r.y1 > r.y0
}

/// The page box `key` (`/MediaBox`, `/CropBox`, ...) of `page`: exactly
/// four numbers, each possibly an indirect reference, normalised. `None`
/// when missing, malformed or without area, which pdf.js also ignores.
pub(crate) fn page_box(doc: &Document, page: &Page, key: &[u8]) -> Option<Rect> {
    let Ok(Object::Array(a)) = doc.resolve(page.dict.get(key)?) else {
        return None;
    };
    let [a0, a1, a2, a3] = a.as_slice() else {
        return None;
    };
    let num = |o| doc.resolve(o).ok().and_then(crate::content::number);
    Some(Rect::new(num(a0)?, num(a1)?, num(a2)?, num(a3)?)).filter(has_area)
}

/// The frame displayed-page coordinates are measured in: the visible
/// area (CropBox within MediaBox, default user space), the rotation (0,
/// 90, 180 or 270, clockwise) and `/UserUnit` (points per user unit), as
/// a viewer such as pdf.js shows the page at scale 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayFrame {
    pub crop: Rect,
    pub rotate: i64,
    pub unit: f64,
}

impl DisplayFrame {
    /// The frame of `page`.
    pub fn of(doc: &Document, page: &Page) -> DisplayFrame {
        let get = |k: &[u8]| page.dict.get(k).and_then(|o| doc.resolve(o).ok());
        let media = page_box(doc, page, b"MediaBox").unwrap_or(LETTER);
        let crop = page_box(doc, page, b"CropBox")
            .and_then(|c| c.intersect(&media))
            .filter(has_area)
            .unwrap_or(media);
        // A whole number, integer or real (pdf.js and MuPDF accept 90.0),
        // on the 90° grid; anything else reads as 0, as pdf.js does.
        let rotate = match get(b"Rotate")
            .and_then(crate::content::number)
            .filter(|r| r.fract() == 0.0 && r.abs() < 1e15)
            .map_or(0, |r| (r as i64).rem_euclid(360))
        {
            r @ (90 | 180 | 270) => r,
            _ => 0,
        };
        let unit = get(b"UserUnit")
            .and_then(crate::content::number)
            .filter(|u| u.is_finite() && *u > 0.0)
            .unwrap_or(1.0);
        DisplayFrame { crop, rotate, unit }
    }

    /// The displayed width and height in points.
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = (self.crop.x1 - self.crop.x0, self.crop.y1 - self.crop.y0);
        let (w, h) = if self.rotate % 180 == 0 {
            (w, h)
        } else {
            (h, w)
        };
        (w * self.unit, h * self.unit)
    }

    /// A point in default user space, in displayed-page coordinates.
    pub fn to_display(&self, x: f64, y: f64) -> (f64, f64) {
        let c = &self.crop;
        let (u, v) = match self.rotate {
            90 => (y - c.y0, x - c.x0),
            180 => (c.x1 - x, y - c.y0),
            270 => (c.y1 - y, c.x1 - x),
            _ => (x - c.x0, c.y1 - y),
        };
        (u * self.unit, v * self.unit)
    }

    /// A rect in displayed-page coordinates, in default user space.
    pub fn to_user(&self, r: &Rect) -> Rect {
        let c = &self.crop;
        let map = |u: f64, v: f64| {
            let (u, v) = (u / self.unit, v / self.unit);
            match self.rotate {
                90 => (c.x0 + v, c.y0 + u),
                180 => (c.x1 - u, c.y0 + v),
                270 => (c.x1 - v, c.y1 - u),
                _ => (c.x0 + u, c.y1 - v),
            }
        };
        let (ax, ay) = map(r.x0, r.y0);
        let (bx, by) = map(r.x1, r.y1);
        Rect::new(ax, ay, bx, by)
    }
}

impl Document {
    /// Redact everything under `rects` on page `index` (0-based), drawing
    /// black boxes over them. Rects are in displayed-page coordinates:
    /// points with the origin at the top-left of the visible page
    /// (CropBox) as shown after `/Rotate`, y down, scaled by `/UserUnit`
    /// (a pdf.js viewport at scale 1; see [`DisplayFrame`]). See [`redact_page`] for what is removed.
    pub fn redact(&mut self, index: usize, rects: &[Rect]) -> Result<Redaction> {
        self.redact_with(index, rects, &RedactOptions::default())
    }

    /// [`Document::redact`] with options.
    pub fn redact_with(
        &mut self,
        index: usize,
        rects: &[Rect],
        opts: &RedactOptions,
    ) -> Result<Redaction> {
        let page = &self.page_at(index)?;
        let frame = DisplayFrame::of(self, page);
        let user: Vec<Rect> = rects.iter().map(|r| frame.to_user(r)).collect();
        redact_page(self, page, &user, opts)
    }

    /// A copy of page `index`: holding the tree would have it walked again.
    fn page_at(&self, index: usize) -> Result<Page> {
        let page = self.page_tree()?.pages.get(index).cloned();
        page.ok_or_else(|| {
            crate::error::Error::new(
                crate::error::ErrorKind::InvalidArgument,
                "page index out of range",
            )
        })
    }

    /// Redact page `index` (0-based), rects in default user space. See [`redact_page`].
    pub fn redact_page(
        &mut self,
        index: usize,
        rects: &[Rect],
        opts: &RedactOptions,
    ) -> Result<Redaction> {
        let page = &self.page_at(index)?;
        redact_page(self, page, rects, opts)
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::document::OpenOptions;
    use crate::writer::SaveOptions;

    fn build(objs: &[String]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        let n = objs.len() + 1;
        out.extend_from_slice(format!("xref\n0 {n}\n0000000000 65535 f \n").as_bytes());
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        out
    }

    fn stream(dict: &str, body: &str) -> String {
        format!(
            "<< {dict} /Length {} >>\nstream\n{body}\nendstream",
            body.len()
        )
    }

    /// Two pages drawing form 6 (which draws form 7); page 1 also has
    /// annotations 8–11 and a widget field in the AcroForm.
    fn doc() -> Document {
        let res = "/Resources << /Font << /F1 5 0 R >> /XObject << /Fm0 6 0 R >> >>";
        let objs = vec![
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [10 0 R] /CO [10 0 R] >> >>"
                .to_string(),
            "<< /Type /Pages /Kids [3 0 R 12 0 R] /Count 2 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R {res} \
                 /Annots [8 0 R 9 0 R 10 0 R 11 0 R] >>"
            ),
            // Unbalanced q and an unterminated text object at the end.
            stream("", "q /Fm0 Do Q q 1 0 0 1 0 120 cm /Fm0 Do q BT"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] \
                 /Resources << /Font << /F1 5 0 R >> /XObject << /Fm1 7 0 R >> >>",
                "BT /F1 10 Tf 10 10 Td (Secret) Tj ET /Fm1 Do",
            ),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Resources << /Font << /F1 5 0 R >> >>",
                "BT /F1 10 Tf 10 30 Td (Nested) Tj ET 50 0 10 10 re f",
            ),
            "<< /Type /Annot /Subtype /Link /Rect [0 0 40 40] /A << /S /URI /URI (http://x) >> >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Link /Rect [150 150 190 190] >>".to_string(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Secret) /Rect [5 5 30 20] \
             /P 3 0 R /Popup 11 0 R >>"
                .to_string(),
            "<< /Type /Annot /Subtype /Popup /Rect [120 120 140 140] /Parent 10 0 R >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 13 0 R {res} >>"
            ),
            stream("", "/Fm0 Do"),
        ];
        Document::open(build(&objs), OpenOptions::default()).unwrap()
    }

    fn content(doc: &Document, i: usize) -> String {
        String::from_utf8_lossy(&doc.page_content(&doc.pages().unwrap()[i]).unwrap()).into_owned()
    }

    /// Every string shown on page `i`, forms included.
    fn shown(doc: &Document, i: usize) -> String {
        let page = &doc.pages().unwrap()[i];
        let mut out = String::new();
        crate::content::walk_page(doc, page, &mut |v| {
            for o in v.op.operands() {
                if let Object::String(s) = o {
                    out.push_str(&String::from_utf8_lossy(&s.bytes));
                }
                if let Object::Array(a) = o {
                    for o in a {
                        if let Object::String(s) = o {
                            out.push_str(&String::from_utf8_lossy(&s.bytes));
                        }
                    }
                }
            }
        })
        .unwrap();
        out
    }

    #[test]
    fn forms_are_redacted_as_copies() {
        let mut d = doc();
        // Covers the first draw of Fm0 only (y 0..50).
        let r = d
            .redact_page(
                0,
                &[Rect::new(0.0, 0.0, 100.0, 45.0)],
                &RedactOptions::default(),
            )
            .unwrap();
        assert_eq!(r.forms_copied, 2, "{r:?}");
        assert_eq!(r.text.glyphs, 12);
        assert_eq!(r.line_art.paths, 1);
        let saved = d.save(&SaveOptions::default()).unwrap();
        let d = Document::open(saved, OpenOptions::default()).unwrap();
        // Page 1: the redacted draw is gone, the one at y=120 isn't.
        let s = shown(&d, 0);
        assert_eq!(s.matches("Secret").count(), 1, "{s}");
        assert_eq!(s.matches("Nested").count(), 1, "{s}");
        // Page 2 still draws the original form.
        assert_eq!(shown(&d, 1), "SecretNested");
        let c = content(&d, 0);
        assert!(c.contains("/QRedact1 Do") && c.contains("/Fm0 Do"), "{c}");
    }

    #[test]
    fn annotations_fields_and_boxes() {
        let mut d = doc();
        let r = d
            .redact_page(
                0,
                &[Rect::new(0.0, 0.0, 45.0, 45.0)],
                &RedactOptions::default(),
            )
            .unwrap();
        // Link and widget overlap; the widget's popup goes with it.
        assert_eq!((r.annotations, r.fields), (3, 1), "{r:?}");
        let page = &d.pages().unwrap()[0];
        let Some(Object::Array(a)) = page.dict.get(b"Annots") else {
            panic!()
        };
        assert_eq!(a.len(), 1);
        assert!(
            d.acroform()
                .is_none_or(|a| matches!(a.get(b"Fields"), Some(Object::Array(f)) if f.is_empty()))
        );
        // The box comes after ET, the open q levels closed and the
        // content's own q … Q wrapper restored.
        let c = content(&d, 0);
        assert!(
            c.trim_end()
                .ends_with("BT\nET\nQ\nQ\nQ\nq\n0 0 0 rg\n0 0 45 45 re\nf\nQ"),
            "{c}"
        );
        let saved = d.save(&SaveOptions::default()).unwrap();
        // The removed widget's field, and its value, isn't written.
        assert!(
            !saved.windows(3).any(|w| w == b"/V "),
            "field value written"
        );
    }

    #[test]
    fn undecodable_forms_are_removed() {
        let objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
             /Resources << /XObject << /Fm0 5 0 R /Fm1 6 0 R >> >> >>"
                .to_string(),
            stream("", "/Fm0 Do /Fm1 Do"),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Filter /XXXDecode",
                "junk",
            ),
            stream(
                "/Type /XObject /Subtype /Form /BBox [100 100 150 150]",
                "100 100 5 5 re f",
            ),
        ];
        let mut d = Document::open(build(&objs), OpenOptions::default()).unwrap();
        let r = d
            .redact_page(
                0,
                &[Rect::new(10.0, 10.0, 20.0, 20.0)],
                &RedactOptions { fill: None },
            )
            .unwrap();
        assert_eq!((r.forms_removed, r.forms_copied), (1, 0));
        let c = content(&d, 0);
        assert!(!c.contains("/Fm0") && c.contains("/Fm1 Do"), "{c}");
    }

    #[test]
    fn display_coordinates_follow_crop_rotation_and_unit() {
        let crop = Rect::new(10.0, 20.0, 110.0, 220.0); // 100 wide, 200 tall
        let r = Rect::new(0.0, 0.0, 10.0, 5.0);
        let f = |rotate, unit| DisplayFrame { crop, rotate, unit };
        // Top-left corner of what is shown, for each rotation.
        assert_eq!(f(0, 1.0).to_user(&r), Rect::new(10.0, 215.0, 20.0, 220.0));
        assert_eq!(f(90, 1.0).to_user(&r), Rect::new(10.0, 20.0, 15.0, 30.0));
        assert_eq!(f(180, 1.0).to_user(&r), Rect::new(100.0, 20.0, 110.0, 25.0));
        assert_eq!(
            f(270, 1.0).to_user(&r),
            Rect::new(105.0, 210.0, 110.0, 220.0)
        );
        assert_eq!(
            f(0, 10.0).to_user(&Rect::new(0.0, 0.0, 100.0, 50.0)),
            Rect::new(10.0, 215.0, 20.0, 220.0)
        );
        assert_eq!(f(90, 2.0).size(), (400.0, 200.0));
        for rot in [0, 90, 180, 270] {
            let fr = f(rot, 3.0);
            let (u, v) = fr.to_display(30.0, 50.0);
            let back = fr.to_user(&Rect::new(u, v, u, v));
            assert!(
                (back.x0 - 30.0).abs() < 1e-9 && (back.y0 - 50.0).abs() < 1e-9,
                "{rot}"
            );
        }
    }

    #[test]
    fn redact_uses_display_coordinates() {
        let objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /Rotate 90 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /CropBox [0 0 200 100] \
             /Contents 4 0 R /Resources << >> >>"
                .to_string(),
            stream("", "0 0 10 10 re f 190 90 10 10 re f"),
        ];
        let mut d = Document::open(build(&objs), OpenOptions::default()).unwrap();
        // Rotated 90°: user (0,0) shows at the top-left.
        let r = d.redact(0, &[Rect::new(0.0, 0.0, 20.0, 20.0)]).unwrap();
        assert_eq!(r.line_art.paths, 1);
        let c = content(&d, 0);
        assert!(
            !c.contains("0 0 10 10 re") && c.contains("190 90 10 10 re"),
            "{c}"
        );
        assert!(c.contains("0 0 20 20 re"), "{c}");
    }

    #[test]
    fn nothing_under_the_rect_still_draws_the_box() {
        let mut d = doc();
        let r = d
            .redact_page(
                1,
                &[Rect::new(150.0, 150.0, 160.0, 160.0)],
                &RedactOptions::default(),
            )
            .unwrap();
        assert_eq!(r, Redaction::default());
        let c = content(&d, 1);
        assert!(c.contains("150 150 10 10 re"));
        // The content is wrapped in q … Q, so a top-level `cm` it leaves
        // set can't move the box (tier-C 0000773 ends in `0.36 … cm`).
        let ops = crate::content::parse(c.as_bytes());
        let ops: Vec<&[u8]> = ops.iter().map(Op::operator).collect();
        assert_eq!(ops.first(), Some(&&b"q"[..]));
        assert_eq!(
            ops[ops.len() - 6..],
            [&b"Q"[..], b"q", b"rg", b"re", b"f", b"Q"]
        );
    }

    /// Every object's bytes in a saved and reopened document: strings,
    /// and stream data decoded.
    fn everything(d: &mut Document) -> Vec<u8> {
        let saved = d.save(&SaveOptions::default()).unwrap();
        let d = Document::open(saved, OpenOptions::default()).unwrap();
        let mut out = Vec::new();
        for id in d.object_ids() {
            match d.get(id) {
                Ok(Object::Stream(s)) => out.extend(d.decoded(s).unwrap_or_default()),
                Ok(o) => out.extend(format!("{o:?}").into_bytes()),
                Err(_) => {}
            }
        }
        out
    }

    fn has(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn replaced_originals_are_not_saved() {
        // An image and a form, each used only by this page, both under
        // the rect, and a shading the rect removes. Their originals must
        // leave the file, not just the page's content.
        let objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R /Fm0 6 0 R >> /Font << /F1 7 0 R >> \
             /Shading << /Sh0 8 0 R >> >> >>"
                .to_string(),
            stream(
                "",
                "q 100 0 0 100 0 0 cm /Im0 Do Q /Fm0 Do q 0 0 50 50 re W n /Sh0 sh Q",
            ),
            // 8 × 1 gray whose samples spell a marker to search for.
            stream(
                "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8",
                "SECRETPX",
            ),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Resources << /Font << /F1 7 0 R >> >>",
                "BT /F1 10 Tf 10 10 Td (Classified) Tj ET",
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 50 0] \
             /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> \
             /Extend [false false] /Name (ShadeMarker) >>"
                .to_string(),
        ];
        let mut d = Document::open(build(&objs), OpenOptions::default()).unwrap();
        assert!(has(&everything(&mut d), b"SECRETPX"));
        let r = d
            .redact_page(
                0,
                &[Rect::new(0.0, 0.0, 200.0, 200.0)],
                &RedactOptions::default(),
            )
            .unwrap();
        assert_eq!(r.images.painted, 1);
        let all = everything(&mut d);
        assert!(!has(&all, b"SECRETPX"), "original image saved");
        assert!(!has(&all, b"Classified"), "original form saved");
        assert!(!has(&all, b"ShadeMarker"), "removed shading saved");
        // The standalone image pass drops the original too.
        let mut d = Document::open(build(&objs), OpenOptions::default()).unwrap();
        let page = d.pages().unwrap()[0].clone();
        crate::redact::image::redact_images(&mut d, &page, &[Rect::new(0.0, 0.0, 200.0, 200.0)])
            .unwrap();
        assert!(!has(&everything(&mut d), b"SECRETPX"));
    }

    #[test]
    fn images_drawn_by_inheriting_forms_stay() {
        // Form 6 has no /Resources, so it draws /Im0 from the page's
        // (tier-C 0000539). Redacting the page's text must keep /Im0.
        let objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R /Fm0 6 0 R >> /Font << /F1 7 0 R >> >> >>"
                .to_string(),
            stream("", "BT /F1 10 Tf 10 10 Td (Gone) Tj ET /Fm0 Do"),
            stream(
                "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8",
                "KEEPPIXS",
            ),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 200]",
                "q 50 0 0 50 100 100 cm /Im0 Do Q",
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut d = Document::open(build(&objs), OpenOptions::default()).unwrap();
        let r = d
            .redact_page(
                0,
                &[Rect::new(0.0, 0.0, 60.0, 30.0)],
                &RedactOptions::default(),
            )
            .unwrap();
        assert_eq!(r.text.glyphs, 4);
        let all = everything(&mut d);
        assert!(
            has(&all, b"KEEPPIXS"),
            "image an inheriting form draws was dropped"
        );
        assert!(!has(&all, b"Gone"));
    }

    #[test]
    fn type3_glyphs_keep_what_they_draw() {
        // A Type 3 font without /Resources whose glyph draws /Im1 from the
        // page's resources (tier-C 0000770 has such fonts): /Im1 stays,
        // while /Im0, painted under the rect, still leaves the file.
        let objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R /Im1 6 0 R >> /Font << /T3 7 0 R >> >> >>"
                .to_string(),
            stream(
                "",
                "q 100 0 0 100 0 0 cm /Im0 Do Q BT /T3 10 Tf 150 150 Td (a) Tj ET",
            ),
            stream(
                "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8",
                "GONEPIXS",
            ),
            stream(
                "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8",
                "GLYPHPIX",
            ),
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [0.1 0 0 0.1 0 0] \
             /CharProcs << /a 8 0 R >> /Encoding << /Differences [97 /a] >> \
             /FirstChar 97 /LastChar 97 /Widths [1] >>"
                .to_string(),
            stream("", "1 0 0 0 1 1 d1 q 1 0 0 1 0 0 cm /Im1 Do Q"),
        ];
        let mut d = Document::open(build(&objs), OpenOptions::default()).unwrap();
        let r = d
            .redact_page(
                0,
                &[Rect::new(0.0, 0.0, 100.0, 100.0)],
                &RedactOptions::default(),
            )
            .unwrap();
        assert_eq!(r.images.painted, 1);
        let all = everything(&mut d);
        assert!(
            has(&all, b"GLYPHPIX"),
            "image a Type 3 glyph draws was dropped"
        );
        assert!(!has(&all, b"GONEPIXS"), "original image saved");
    }
}
