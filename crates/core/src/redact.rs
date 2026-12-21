//! Redaction (#95–#99).
//!
//! Text (#95): every glyph whose box overlaps a redaction rectangle is
//! removed from the page's content. The rest of the line keeps its place:
//! the shown string is split and each removed glyph's advance becomes a
//! `TJ` adjustment. Removed bytes are gone from the output, not hidden, and
//! marked-content spans that held removed text lose `/ActualText`, `/Alt`
//! and `/E` (§14.9), which would otherwise repeat it.
//!
//! Images (#96) are in [`image`]: covered pixels are painted, and an image
//! that can't be decoded is removed whole.
//!
//! Line art (#97) is in [`line_art`]: paths and shadings whose bounds
//! touch a rect are removed.
//!
//! [`redact_page`] (#98) runs all three over the page and the form
//! XObjects a rect touches (as copies), removes touching annotations,
//! widgets and links, and draws the black boxes.

mod codec;
pub mod image;
pub mod line_art;
pub mod page;
mod prune;

pub use image::{ImageRedaction, redact_images};
pub use line_art::{LineArtRedaction, redact_line_art};
pub use page::{DisplayFrame, RedactOptions, Redaction, redact_page};
pub(crate) use page::{LETTER, has_area, page_box};

use std::collections::{HashMap, HashSet};

use crate::content::{GraphicsState, Op, Rect, walk_ops};
use crate::document::Document;
use crate::error::Result;
use crate::font::Font;
use crate::object::{Dict, Name, Object, PdfString};
use crate::pagetree::Page;
use prune::{Item, ShowInfo};

/// What [`redact_text`] removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextRedaction {
    /// Glyphs removed from the page's content.
    pub glyphs: usize,
    /// Marked-content spans that lost `/ActualText`, `/Alt` or `/E`.
    pub marked_content: usize,
}

/// Keys of a marked-content property list that repeat its text.
const TEXT_KEYS: [&[u8]; 3] = [b"ActualText", b"Alt", b"E"];

/// One text-showing operation with glyphs to remove.
struct Plan {
    font: Font,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    /// `(item, start)` of each removed glyph (see [`crate::font::GlyphSource`]).
    removed: HashSet<(usize, usize)>,
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.x0 <= b.x1 && a.x1 >= b.x0 && a.y0 <= b.y1 && a.y1 >= b.y0
}

/// One content stream to redact: its operations, its resources (resolved
/// and owned, so passes can add to them) and the state it starts under,
/// in default user space.
#[derive(Debug, Clone)]
pub(crate) struct Target {
    pub(crate) ops: Vec<Op>,
    pub(crate) res: Dict,
    pub(crate) start: GraphicsState,
}

impl Target {
    /// A page's own content.
    pub(crate) fn of_page(doc: &Document, page: &Page) -> Result<Target> {
        Ok(Target {
            ops: doc.page_ops(page)?,
            res: page
                .dict
                .get(b"Resources")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(Object::as_dict)
                .cloned()
                .unwrap_or_default(),
            start: GraphicsState::default(),
        })
    }

    /// A resolved resource category (`XObject`, `Font`, ...).
    pub(crate) fn sub(&self, doc: &Document, key: &[u8]) -> Option<Dict> {
        self.res
            .get(key)
            .and_then(|o| doc.resolve(o).ok())
            .and_then(Object::as_dict)
            .cloned()
    }

    /// Walk the stream (and the forms it draws).
    pub(crate) fn walk(&self, doc: &Document, visit: &mut dyn FnMut(&crate::content::Visit<'_>)) {
        walk_ops(doc, &self.ops, Some(&self.res), self.start.clone(), visit);
    }

    /// Drop the `/XObject` and `/Shading` resources the stream no longer uses.
    /// A painted or removed image, a copied form and a removed shading would
    /// otherwise stay in the resources, and in the saved file, unredacted.
    /// `res` is the stream's own copy (the page's, or a copied form's), so
    /// other users of those objects keep them.
    pub(crate) fn drop_unused(&mut self, doc: &Document) {
        self.prune_resources(doc, false);
    }

    /// [`drop_unused`](Self::drop_unused), and with `fonts` also the `/Font`
    /// entries no `Tf` names any more (D217). Without it a font whose text
    /// was all redacted stays in the resources, and so its program and
    /// `/ToUnicode` (which list the removed characters) stay in the file.
    /// A font is kept when any doubt remains: a form that can't be read, or
    /// a pattern or soft-mask group with no resources of its own, might
    /// draw text with this stream's fonts.
    pub(crate) fn prune_resources(&mut self, doc: &Document, fonts: bool) {
        // Names drawn by this stream, and by the forms it draws that have
        // no resources of their own and so use these (§7.8.3). A plain
        // list: there are few, and a set's hashing costs WASM size (D6).
        let mut used: Vec<Vec<u8>> = Vec::new();
        let mut used_fonts: Vec<Vec<u8>> = Vec::new();
        let mut unsure = !fonts || self.borrows_resources(doc);
        self.walk(doc, &mut |v| {
            let op = v.op.operator();
            if !matches!(op, b"Do" | b"sh" | b"Tf") {
                return;
            }
            let inherits = v.location.form.is_none_or(|id| {
                matches!(doc.get(id), Ok(Object::Stream(s)) if s.dict.get(b"Resources").is_none())
            });
            let Some(Object::Name(n)) = v.op.operands().first() else {
                return;
            };
            if inherits {
                let list = if op == b"Tf" {
                    &mut used_fonts
                } else {
                    &mut used
                };
                list.push(n.as_bytes().to_vec());
            }
            // A form that inherits these resources but isn't walked.
            if inherits && op == b"Do" && !unsure {
                let form = v
                    .resources
                    .and_then(|r| r.get(b"XObject"))
                    .and_then(|x| doc.resolve(x).ok())
                    .and_then(Object::as_dict)
                    .and_then(|x| x.get(n.as_bytes()))
                    .and_then(|o| doc.resolve(o).ok());
                if let Some(Object::Stream(s)) = form
                    && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Form")
                    && s.dict.get(b"Resources").is_none()
                {
                    unsure = v.location.depth >= crate::content::MAX_FORM_DEPTH
                        || doc.decoded(s).is_err();
                }
            }
        });
        // Type 3 glyph procedures without resources of their own use these
        // too (§9.6.5): what they draw counts as used.
        for (_, f) in self.sub(doc, b"Font").unwrap_or_default().iter() {
            let Some(f) = doc.resolve(f).ok().and_then(Object::as_dict) else {
                continue;
            };
            if f.get(b"Subtype").and_then(Object::as_name) != Some(b"Type3")
                || f.get(b"Resources").is_some()
            {
                continue;
            }
            let Some(procs) = f
                .get(b"CharProcs")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(Object::as_dict)
            else {
                continue;
            };
            for (_, g) in procs.iter() {
                let Ok(Object::Stream(g)) = doc.resolve(g) else {
                    continue;
                };
                for op in crate::content::parse(&doc.decoded(g).unwrap_or_default()) {
                    if matches!(op.operator(), b"Do" | b"sh" | b"Tf")
                        && let Some(Object::Name(n)) = op.operands().first()
                    {
                        let list = if op.operator() == b"Tf" {
                            &mut used_fonts
                        } else {
                            &mut used
                        };
                        list.push(n.as_bytes().to_vec());
                    }
                }
            }
        }
        for key in [&b"XObject"[..], b"Shading", b"Font"] {
            let list = if key == b"Font" {
                if unsure {
                    continue;
                }
                &used_fonts
            } else {
                &used
            };
            let Some(mut d) = self.sub(doc, key) else {
                continue;
            };
            let before = d.len();
            d.retain(|n| list.iter().any(|u| u.as_slice() == n.as_bytes()));
            if d.len() != before {
                self.res.insert(Name::new(key), Object::Dict(d));
            }
        }
    }

    /// Whether something that isn't walked might use these resources
    /// without having its own: a tiling pattern or a soft mask's group with
    /// no `/Resources` (§7.8.3, §8.7.3.3, §11.6.5.2).
    fn borrows_resources(&self, doc: &Document) -> bool {
        let bare = |o: &Object| matches!(doc.resolve(o), Ok(Object::Stream(s)) if s.dict.get(b"Resources").is_none());
        let patterns = self.sub(doc, b"Pattern").unwrap_or_default();
        if patterns.iter().any(|(_, p)| bare(p)) {
            return true;
        }
        let dict = |o: &Object| doc.resolve(o).ok().and_then(Object::as_dict).cloned();
        self.sub(doc, b"ExtGState")
            .unwrap_or_default()
            .iter()
            .any(|(_, g)| {
                dict(g)
                    .and_then(|g| g.get(b"SMask").and_then(dict))
                    .and_then(|m| m.get(b"G").map(bare))
                    .unwrap_or(false)
            })
    }
}

/// Add `id` to `res`'s `/XObject` under a fresh `QRedactN` name. The
/// category is copied into `res` as a direct dictionary, so a shared
/// resource object is never edited.
pub(crate) fn add_xobject(doc: &Document, res: &mut Dict, id: crate::object::ObjId) -> Name {
    let mut xo = res
        .get(b"XObject")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_dict)
        .cloned()
        .unwrap_or_default();
    let mut n = 0usize;
    let name = loop {
        n = n.saturating_add(1);
        let name = format!("QRedact{n}");
        if xo.get(name.as_bytes()).is_none() {
            break Name::from(name.as_str());
        }
    };
    xo.insert(name.clone(), Object::Ref(id));
    res.insert(Name::from("XObject"), Object::Dict(xo));
    name
}

/// Give a page its own (direct) resources dictionary.
pub(crate) fn set_resources(
    doc: &mut Document,
    page: crate::object::ObjId,
    res: Dict,
) -> Result<()> {
    if let Object::Dict(pd) = doc.get(page)? {
        let mut pd = pd.clone();
        pd.insert(Name::from("Resources"), Object::Dict(res));
        doc.set(page, Object::Dict(pd));
    }
    Ok(())
}

/// Remove the text under `rects` (default user space) from `page`'s own
/// content. Leaves the page untouched when nothing overlaps.
pub fn redact_text(doc: &mut Document, page: &Page, rects: &[Rect]) -> Result<TextRedaction> {
    let mut t = Target::of_page(doc, page)?;
    match text_pass(doc, &t, rects) {
        Some((ops, report)) => {
            t.ops = ops;
            // The fonts of text that is gone must go with it (D217).
            t.prune_resources(doc, true);
            doc.set_page_ops(page.id, &t.ops)?;
            set_resources(doc, page.id, t.res)?;
            Ok(report)
        }
        None => Ok(TextRedaction::default()),
    }
}

/// The text pass over one stream's own operations: the new operations,
/// or `None` when nothing overlaps.
pub(crate) fn text_pass(
    doc: &Document,
    t: &Target,
    rects: &[Rect],
) -> Option<(Vec<Op>, TextRedaction)> {
    let mut report = TextRedaction::default();
    if rects.is_empty() {
        return None;
    }
    let mut plans: HashMap<usize, Plan> = HashMap::new();
    // What each show of the stream's own content runs under, for merging
    // the pen movement of one that loses every glyph (D217).
    let mut infos: HashMap<usize, ShowInfo> = HashMap::new();
    t.walk(doc, &mut |v| {
        if v.location.form.is_some() {
            return;
        }
        if let Some(font) = v.font {
            infos.insert(
                v.location.index,
                ShowInfo {
                    size: v.state.text.size,
                    scale: v.state.text.horizontal_scale,
                    vertical: font.vertical,
                },
            );
        }
        if v.glyphs.is_empty() {
            return;
        }
        let removed: HashSet<(usize, usize)> = v
            .glyphs
            .iter()
            .filter(|g| rects.iter().any(|r| overlaps(&g.bbox, r)))
            .map(|g| (g.source.item, g.source.start))
            .collect();
        let Some(font) = v.font else { return };
        if removed.is_empty() {
            return;
        }
        let ts = &v.state.text;
        let (mut tc, mut tw) = (ts.char_spacing, ts.word_spacing);
        if v.op.operator() == b"\"" {
            tw = v.op.num(0).unwrap_or(tw);
            tc = v.op.num(1).unwrap_or(tc);
        }
        report.glyphs = report.glyphs.saturating_add(removed.len());
        plans.insert(
            v.location.index,
            Plan {
                font: font.clone(),
                size: ts.size,
                char_spacing: tc,
                word_spacing: tw,
                removed,
            },
        );
    });
    if plans.is_empty() {
        return None;
    }

    let properties = t.sub(doc, b"Properties");
    let mut out: Vec<Item> = Vec::with_capacity(t.ops.len());
    // Indices in `out` of the open marked-content operators, and whether
    // each has held removed text.
    let mut open: Vec<(usize, bool)> = Vec::new();
    let mut touched: Vec<usize> = Vec::new();
    for (index, op) in t.ops.iter().enumerate() {
        match op.operator() {
            b"BMC" | b"BDC" => open.push((out.len(), false)),
            b"EMC" => {
                if let Some((at, true)) = open.pop() {
                    touched.push(at);
                }
            }
            _ => {}
        }
        match plans.get(&index) {
            Some(plan) => {
                open.iter_mut().for_each(|o| o.1 = true);
                let mut new = rewrite(op, plan);
                // The last operation is the show; `'` and `"` put their
                // `Tw`, `Tc` and `T*` before it.
                let show = new.pop();
                out.extend(new.into_iter().map(Item::plain));
                out.extend(show.map(|op| Item {
                    emptied: prune::is_number_only(&op),
                    info: infos.get(&index).copied(),
                    op,
                }));
            }
            None => out.push(Item {
                op: op.clone(),
                info: infos.get(&index).copied(),
                emptied: false,
            }),
        }
    }
    touched.extend(open.iter().filter(|o| o.1).map(|o| o.0));
    for at in touched {
        if let Some(item) = out.get_mut(at)
            && let Some(new) = strip_marked_text(&item.op, properties.as_ref())
        {
            item.op = new;
            report.marked_content = report.marked_content.saturating_add(1);
        }
    }
    let reads = forms_reading_font(doc, t);
    Some((prune::prune(out, &reads), report))
}

/// The names of the forms this stream draws that show text with the font
/// they are drawn under: a show before any `Tf` of their own (§8.10.1: a
/// form starts from the graphics state it is drawn under, text state
/// included). A form that can't be read, or is nested too deep, counts.
fn forms_reading_font(doc: &Document, t: &Target) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = Vec::new();
    let xobjects = t.sub(doc, b"XObject").unwrap_or_default();
    // Forms already looked at, with the answer: a form met again while
    // it is being looked at (a cycle) counts.
    let mut seen: Vec<(crate::object::ObjId, bool)> = Vec::new();
    for op in &t.ops {
        if let (b"Do", Some(Object::Name(n))) = (op.operator(), op.operands().first())
            && !names.iter().any(|x| x.as_slice() == n.as_bytes())
            && let Some(x) = xobjects.get(n.as_bytes())
            && reads_font(doc, x, &t.res, 0, &mut seen)
        {
            names.push(n.as_bytes().to_vec());
        }
    }
    names
}

fn reads_font(
    doc: &Document,
    form: &Object,
    outer: &Dict,
    depth: usize,
    seen: &mut Vec<(crate::object::ObjId, bool)>,
) -> bool {
    if let Object::Ref(id) = form {
        if let Some((_, answer)) = seen.iter().find(|(i, _)| i == id) {
            return *answer;
        }
        seen.push((*id, true));
        let answer = reads_font_of(doc, form, outer, depth, seen);
        if let Some(slot) = seen.iter_mut().find(|(i, _)| i == id) {
            slot.1 = answer;
        }
        return answer;
    }
    reads_font_of(doc, form, outer, depth, seen)
}

fn reads_font_of(
    doc: &Document,
    form: &Object,
    outer: &Dict,
    depth: usize,
    seen: &mut Vec<(crate::object::ObjId, bool)>,
) -> bool {
    let Ok(Object::Stream(s)) = doc.resolve(form) else {
        return false;
    };
    if s.dict.get(b"Subtype").and_then(Object::as_name) != Some(b"Form") {
        return false;
    }
    let Ok(content) = doc.decoded(s) else {
        return true;
    };
    if depth >= crate::content::MAX_FORM_DEPTH {
        return true;
    }
    let own = s
        .dict
        .get(b"Resources")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_dict);
    let res = own.unwrap_or(outer);
    let xobjects = res
        .get(b"XObject")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_dict);
    // Whether a `Tf` has run, with `q` and `Q` saving and restoring that.
    let mut set = false;
    let mut saved: Vec<bool> = Vec::new();
    for op in crate::content::parse(&content) {
        match op.operator() {
            b"Tf" => set = true,
            b"q" => saved.push(set),
            b"Q" => set = saved.pop().unwrap_or(set),
            b"Tj" | b"TJ" | b"'" | b"\"" if !set => return true,
            b"Do" if !set => {
                if let Some(Object::Name(n)) = op.operands().first()
                    && let Some(x) = xobjects.and_then(|d| d.get(n.as_bytes()))
                    && reads_font(doc, x, res, depth.saturating_add(1), seen)
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// A `BDC` without the property-list keys that repeat its text; a named
/// property list is inlined as a stripped copy. `None` if nothing changes.
fn strip_marked_text(op: &Op, properties: Option<&Dict>) -> Option<Op> {
    if op.operator() != b"BDC" {
        return None;
    }
    let [tag, props] = op.operands() else {
        return None;
    };
    let mut dict = match props {
        Object::Dict(d) => d.clone(),
        Object::Name(n) => match properties?.get(n.as_bytes())? {
            Object::Dict(d) => d.clone(),
            _ => return None,
        },
        _ => return None,
    };
    let mut changed = false;
    for k in TEXT_KEYS {
        changed |= dict.remove(k).is_some();
    }
    changed.then(|| Op::new(b"BDC", vec![tag.clone(), Object::Dict(dict)]))
}

/// Push a `TJ` adjustment, merging with a number just before it.
fn push_adjust(items: &mut Vec<Object>, n: f64) {
    if let Some(last) = items.last_mut()
        && let Some(m) = crate::content::number(last)
    {
        *last = Object::Real(m + n);
        return;
    }
    items.push(Object::Real(n));
}

/// The `TJ` adjustment that moves the pen as far as `g` did.
fn advance_adjust(plan: &Plan, g: &crate::font::Glyph) -> Option<f64> {
    let font = &plan.font;
    let w = if font.vertical {
        font.to_text(0.0, g.vertical_advance).1
    } else {
        font.to_text(g.width, 0.0).0
    };
    let ws = if g.word_space { plan.word_spacing } else { 0.0 };
    let adv = w * plan.size + plan.char_spacing + ws;
    let a = -adv * 1000.0 / plan.size;
    a.is_finite().then_some(a)
}

/// Rebuild one string of a shown operation, dropping removed glyphs.
fn split_string(plan: &Plan, item: usize, s: &PdfString, items: &mut Vec<Object>) {
    let mut run: Vec<u8> = Vec::new();
    let flush = |run: &mut Vec<u8>, items: &mut Vec<Object>| {
        if !run.is_empty() {
            items.push(Object::String(PdfString {
                bytes: std::mem::take(run),
                hex: s.hex,
            }));
        }
    };
    for g in plan.font.glyphs(&s.bytes) {
        let end = g.start.saturating_add(g.len);
        if plan.removed.contains(&(item, g.start)) {
            flush(&mut run, items);
            if let Some(a) = advance_adjust(plan, &g) {
                push_adjust(items, a);
            }
        } else if let Some(b) = s.bytes.get(g.start..end) {
            run.extend_from_slice(b);
        }
    }
    flush(&mut run, items);
}

/// The operations that replace a text-showing `op`: a `TJ` without the
/// removed glyphs, preceded by what `'` and `"` did before showing.
fn rewrite(op: &Op, plan: &Plan) -> Vec<Op> {
    let mut items = Vec::new();
    let mut out = Vec::new();
    let string_at = |i: usize| match op.operands().get(i) {
        Some(Object::String(s)) => Some((i, s)),
        _ => None,
    };
    let shown = match op.operator() {
        b"TJ" => {
            if let Some(Object::Array(a)) = op.operands().last() {
                for (i, o) in a.iter().enumerate() {
                    match o {
                        Object::String(s) => split_string(plan, i, s, &mut items),
                        o => match crate::content::number(o) {
                            Some(n) => push_adjust(&mut items, n),
                            None => items.push(o.clone()),
                        },
                    }
                }
            }
            None
        }
        b"\"" => {
            if let [aw, ac, ..] = op.operands() {
                out.push(Op::new(b"Tw", vec![aw.clone()]));
                out.push(Op::new(b"Tc", vec![ac.clone()]));
            }
            out.push(Op::new(b"T*", vec![]));
            string_at(2)
        }
        b"'" => {
            out.push(Op::new(b"T*", vec![]));
            op.operands()
                .iter()
                .enumerate()
                .rev()
                .find_map(|(i, _)| string_at(i))
        }
        _ => op
            .operands()
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, _)| string_at(i)),
    };
    if let Some((i, s)) = shown {
        split_string(plan, i, s, &mut items);
    }
    out.push(Op::new(b"TJ", vec![Object::Array(items)]));
    out
}

impl Document {
    /// Remove the text under `rects` from page `index` (0-based). See
    /// [`redact_text`].
    pub fn redact_page_text(&mut self, index: usize, rects: &[Rect]) -> Result<TextRedaction> {
        let pages = self.pages()?;
        let page = pages.get(index).ok_or_else(|| {
            crate::error::Error::new(
                crate::error::ErrorKind::InvalidArgument,
                "page index out of range",
            )
        })?;
        redact_text(self, page, rects)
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
    use crate::content::{parse, walk_page};
    use crate::document::OpenOptions;
    use crate::writer::SaveOptions;

    /// A one-page PDF with Helvetica as /F1 and the given content.
    fn pdf(body: &str, extra_res: &str) -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R \
                 /Resources << /Font << /F1 5 0 R >> {extra_res} >> >>"
            ),
            format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    /// `(code, origin)` of every glyph shown on page 0.
    fn glyphs(doc: &Document) -> Vec<(u32, (f64, f64))> {
        let page = &doc.pages().unwrap()[0];
        let mut out = Vec::new();
        walk_page(doc, page, &mut |v| {
            out.extend(v.glyphs.iter().map(|g| (g.code, g.origin)));
        })
        .unwrap();
        out
    }

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6
    }

    /// Redact `rect` and check the survivors keep their positions; returns
    /// the saved document's page content.
    fn check(body: &str, extra_res: &str, rect: Rect, gone: &[u8]) -> (TextRedaction, Vec<u8>) {
        let mut doc = Document::open(pdf(body, extra_res), OpenOptions::default()).unwrap();
        let before = glyphs(&doc);
        let report = doc.redact_page_text(0, &[rect]).unwrap();
        let after = glyphs(&doc);
        let page = &doc.pages().unwrap()[0];
        let mut kept = Vec::new();
        let _ = page;
        for (code, at) in &after {
            assert!(
                before.iter().any(|(c, b)| c == code && close(*b, *at)),
                "glyph {code} moved to {at:?}"
            );
            kept.push(*code);
        }
        for c in gone {
            assert!(!kept.contains(&u32::from(*c)), "{} survived", *c as char);
        }
        assert_eq!(before.len() - after.len(), report.glyphs);
        let saved = doc.save(&SaveOptions::default()).unwrap();
        let re = Document::open(saved, OpenOptions::default()).unwrap();
        let content = re.page_content(&re.pages().unwrap()[0]).unwrap();
        (report, content)
    }

    #[test]
    fn splits_tj_and_keeps_positions() {
        // "Secret" starts at x=100; Helvetica 10pt: S=6.67 e=5.56 ...
        let body = "BT /F1 10 Tf 100 100 Td (A Secret B) Tj ET";
        // Cover "Secret": from 100 + (667+278)/100 = 109.45 onwards.
        let (r, content) = check(body, "", Rect::new(110.0, 99.0, 138.0, 108.0), b"Secr");
        assert_eq!(r.glyphs, 6);
        let ops = parse(&content);
        assert!(ops.iter().any(|o| o.operator() == b"TJ"));
        assert!(!content.windows(3).any(|w| w == b"Sec"));
    }

    #[test]
    fn tj_arrays_quote_and_spacing() {
        let body = "BT /F1 12 Tf 3 Tc 2 Tw 14 TL 50 200 Td [(Hel) -250 (lo world)] TJ \
                    (next line) ' 4 1 (third one) \" ET";
        let (r, content) = check(body, "", Rect::new(0.0, 160.0, 300.0, 210.0), b"Hloext");
        assert!(r.glyphs > 15);
        assert!(!content.windows(4).any(|w| w == b"next"));
        // Nothing left to show, but the pen moves exactly as before; the
        // third line (under the rect too, at y=172) is gone as well.
        assert!(!content.windows(5).any(|w| w == b"third"));
    }

    #[test]
    fn partial_tj_array() {
        let body = "BT /F1 12 Tf 3 Tc 2 Tw 50 200 Td [(Hel) -250 (lo world)] TJ ET";
        // Only "world": after "Hello " ~ x=50+... ; cover x >= 100.
        check(body, "", Rect::new(100.0, 190.0, 300.0, 215.0), b"wrd");
    }

    #[test]
    fn strips_actual_text() {
        let body = "/Span << /ActualText (Secret) /Lang (en) >> BDC BT /F1 10 Tf 100 100 Td \
                    (Secret) Tj ET EMC /Span /P1 BDC BT /F1 10 Tf 100 50 Td (Secret) Tj ET EMC \
                    /Span << /ActualText (Public) >> BDC BT /F1 10 Tf 10 10 Td (Public) Tj ET EMC";
        let res = "/Properties << /P1 << /Alt (Secret) >> >>";
        let (r, content) = check(body, res, Rect::new(90.0, 40.0, 200.0, 120.0), b"S");
        assert_eq!(r.marked_content, 2);
        let text = String::from_utf8_lossy(&content);
        assert!(!text.contains("Secret"), "{text}");
        assert!(text.contains("(Public)") && text.contains("/Lang"));
    }

    #[test]
    fn untouched_page_is_left_alone() {
        let body = "BT /F1 10 Tf 100 100 Td (Hello) Tj ET";
        let mut doc = Document::open(pdf(body, ""), OpenOptions::default()).unwrap();
        let r = doc
            .redact_page_text(0, &[Rect::new(0.0, 0.0, 10.0, 10.0)])
            .unwrap();
        assert_eq!(r, TextRedaction::default());
        let page = &doc.pages().unwrap()[0];
        assert!(matches!(page.dict.get(b"Contents"), Some(Object::Ref(id)) if id.num == 4));
    }
}
