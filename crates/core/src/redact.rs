//! Redaction (#95–#99).
//!
//! Text (#95): every glyph whose box overlaps a redaction rectangle is
//! removed from the page's content. The rest of the line keeps its place:
//! the shown string is split and each removed glyph's advance becomes a
//! `TJ` adjustment. Removed bytes are gone from the output, not hidden.
//!
//! What would repeat removed content goes with it ([`tags`], D218):
//! marked-content spans that held it lose `/ActualText`, `/Alt` and `/E`,
//! the structure elements it belongs to lose those and `/T` (§14.9), and
//! the page loses its thumbnail.
//!
//! Images (#96) are in [`image`]: covered pixels are painted, and an image
//! that can't be decoded is removed whole.
//!
//! Line art (#97) is in [`line_art`]: paths and shadings whose bounds
//! touch a rect are removed, or for a path that is only stroked, one of
//! whose segments does (D242).
//!
//! Resources dictionaries elsewhere in the file that still name what was
//! removed lose those entries, unless content that remains needs them
//! ([`shared`], D222, D223).
//!
//! [`redact_page`] (#98) runs all three over the page and the form
//! XObjects a rect touches (as copies), removes touching annotations,
//! widgets and links, and draws the black boxes.

mod codec;
pub mod image;
pub mod line_art;
pub mod page;
mod prune;
mod shared;
mod tags;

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
use crate::work;
use prune::{Item, ShowInfo};
pub(crate) use tags::Removed;

/// What [`redact_text`] removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextRedaction {
    /// Glyphs removed from the page's content.
    pub glyphs: usize,
    /// Marked-content spans that lost `/ActualText`, `/Alt` or `/E`,
    /// because text, pixels or line art inside them were removed.
    pub marked_content: usize,
}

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
        doc.start_page(page.id);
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
    /// An error when the walk stopped at `Limits::max_work`: what it saw is
    /// then only a part, and nothing may be written from it.
    pub(crate) fn walk(
        &self,
        doc: &Document,
        visit: &mut dyn FnMut(&crate::content::Visit<'_>),
    ) -> Result<()> {
        walk_ops(doc, &self.ops, Some(&self.res), self.start.clone(), visit);
        doc.check_work()
    }

    /// Drop the operations that select a pattern nothing paints with any
    /// more: they would keep the pattern, with its text and images, in the
    /// file (D224). `cs /Pattern` stays; alone it paints nothing. `page` says
    /// this is a page's content, not a form's.
    pub(crate) fn drop_unseen_patterns(&mut self, doc: &Document, page: bool) {
        let unseen = prune::unseen_patterns(doc, &self.ops, &[&self.res], page);
        let mut unseen = unseen.into_iter();
        self.ops.retain(|_| unseen.next() != Some(true));
    }

    /// Drop the `/XObject` and `/Shading` resources the stream no longer uses.
    /// A painted or removed image, a copied form and a removed shading would
    /// otherwise stay in the resources, and in the saved file, unredacted.
    /// `res` is the stream's own copy (the page's, or a copied form's), so
    /// other users of those objects keep them.
    ///
    /// With `text_gone`, also the `/Font` entries no `Tf` names any more
    /// (D217): a font whose text was all redacted would keep its program
    /// and `/ToUnicode`, which list the removed characters, in the file.
    /// And the `/Properties` lists no `BDC` or `DP` names, which may spell
    /// out removed text (D218). Glyphs, painted tiling patterns, soft-mask
    /// groups and the forms they draw, without resources of their own, are
    /// read for what they name (D236). These are kept when any doubt
    /// remains: such content that can't be read, or is nested too deep,
    /// might use any of this stream's; it is noted in `unread`, with the
    /// entries it keeps (D234).
    pub(crate) fn prune_resources(
        &mut self,
        doc: &Document,
        text_gone: bool,
        unread: &mut shared::Unread,
    ) -> Result<()> {
        // Names drawn by this stream, and by the forms it draws that have
        // no resources of their own and so use these (§7.8.3). A plain
        // list: there are few, and a set's hashing costs WASM size (D6).
        let mut used: Vec<Vec<u8>> = Vec::new();
        let mut used_fonts: Vec<Vec<u8>> = Vec::new();
        let mut used_lists: Vec<Vec<u8>> = Vec::new();
        // The patterns painted with (D236).
        let mut painted: Vec<Vec<u8>> = Vec::new();
        // An inheriting form or glyph that couldn't be read.
        let mut blind: Vec<crate::object::ObjId> = Vec::new();
        // The fonts that stay: set by a `Tf` or a graphics state, or kept
        // anyway. A Type 3 one's glyphs use resources only then (D226).
        let mut kept: Vec<Object> = Vec::new();
        self.walk(doc, &mut |v| {
            let op = v.op.operator();
            // `BDC` and `DP` name their list after the tag, `scn` its
            // pattern after the components.
            let at = match op {
                b"Do" | b"sh" | b"Tf" => 0,
                b"BDC" | b"DP" => 1,
                b"sc" | b"scn" | b"SC" | b"SCN" => v.op.operands().len().saturating_sub(1),
                _ => return,
            };
            let inherits = v.location.form.is_none_or(|id| {
                matches!(doc.get(id), Ok(Object::Stream(s)) if s.dict.get(b"Resources").is_none())
            });
            let Some(Object::Name(n)) = v.op.operands().get(at) else {
                return;
            };
            if op == b"Tf"
                && let Some(font) = v.resources.and_then(|r| font_of(doc, r, n.as_bytes()))
                && !kept.contains(font)
            {
                kept.push(font.clone());
            }
            if inherits {
                let list = match op {
                    b"Tf" => &mut used_fonts,
                    b"BDC" | b"DP" => &mut used_lists,
                    b"Do" | b"sh" => &mut used,
                    _ => &mut painted,
                };
                list.push(n.as_bytes().to_vec());
            }
            // A form that inherits these resources but isn't walked.
            if inherits && op == b"Do" && text_gone {
                let entry = v
                    .resources
                    .and_then(|r| r.get(b"XObject"))
                    .and_then(|x| doc.resolve(x).ok())
                    .and_then(Object::as_dict)
                    .and_then(|x| x.get(n.as_bytes()));
                let form = entry.and_then(|o| doc.resolve(o).ok());
                if let Some(Object::Stream(s)) = form
                    && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Form")
                    && s.dict.get(b"Resources").is_none()
                    && (v.location.depth >= crate::content::MAX_FORM_DEPTH
                        || doc.decoded(s).is_err())
                {
                    blind.extend(entry.and_then(Object::as_ref_id));
                }
            }
        })?;
        for (_, g) in self.sub(doc, b"ExtGState").unwrap_or_default().iter() {
            let state = doc.resolve(g).ok().and_then(Object::as_dict);
            if let Some(Object::Array(font)) = state.and_then(|g| g.get(b"Font")) {
                kept.extend(font.first().cloned());
            }
        }
        let xobjects = self.sub(doc, b"XObject").unwrap_or_default();
        let patterns = self.sub(doc, b"Pattern").unwrap_or_default();
        let bare = |o: &Object| matches!(doc.resolve(o), Ok(Object::Stream(s)) if s.dict.get(b"Resources").is_none());
        // Content without resources of its own that uses these, and isn't
        // walked (§7.8.3): Type 3 glyph procedures (§9.6.5), tiling
        // patterns painted with (D236), soft-mask groups (§11.6.5.2), and
        // the forms without any they draw. What it names counts as used,
        // and the fonts it sets stay in turn. With `depth`.
        let mut streams: Vec<(Object, usize)> = Vec::new();
        for (_, g) in self.sub(doc, b"ExtGState").unwrap_or_default().iter() {
            let mask = doc
                .resolve(g)
                .ok()
                .and_then(Object::as_dict)
                .and_then(|g| g.get(b"SMask"));
            let group = mask
                .and_then(|m| doc.resolve(m).ok())
                .and_then(Object::as_dict);
            if let Some(group) = group.and_then(|m| m.get(b"G"))
                && bare(group)
            {
                streams.push((group.clone(), 0));
            }
        }
        let (mut next_font, mut next_paint) = (0, 0);
        // When in doubt every font stays, and every glyph is read.
        let mut all = false;
        let mut seen: Vec<crate::object::ObjId> = Vec::new();
        loop {
            if !all && (!text_gone || !blind.is_empty()) {
                all = true;
                let own = self.sub(doc, b"Font").unwrap_or_default();
                kept.extend(own.iter().map(|(_, f)| f.clone()));
                continue;
            }
            if let Some(name) = painted.get(next_paint) {
                next_paint = next_paint.saturating_add(1);
                if let Some(p) = patterns.get(name)
                    && bare(p)
                {
                    streams.push((p.clone(), 0));
                }
                continue;
            }
            if let Some(font) = kept.get(next_font) {
                next_font = next_font.saturating_add(1);
                let f = doc.resolve(font).ok().and_then(Object::as_dict);
                if let Some(f) = f
                    && f.get(b"Subtype").and_then(Object::as_name) == Some(b"Type3")
                    && f.get(b"Resources").is_none()
                    && let Some(procs) = f
                        .get(b"CharProcs")
                        .and_then(|o| doc.resolve(o).ok())
                        .and_then(Object::as_dict)
                {
                    streams.extend(procs.iter().map(|(_, g)| (g.clone(), 0)));
                }
                continue;
            }
            let Some((g, depth)) = streams.pop() else {
                break;
            };
            if let Some(id) = g.as_ref_id() {
                if seen.contains(&id) {
                    continue;
                }
                seen.push(id);
            }
            let Ok(Object::Stream(s)) = doc.resolve(&g) else {
                continue;
            };
            let data = doc.decoded(s).ok();
            let Some(data) = data.filter(|_| depth < crate::content::MAX_FORM_DEPTH) else {
                // It may use any of these.
                blind.extend(g.as_ref_id());
                continue;
            };
            for op in crate::content::parse(&data) {
                let operator = op.operator();
                let (list, at) = match operator {
                    b"Tf" => (&mut used_fonts, 0),
                    b"Do" | b"sh" => (&mut used, 0),
                    b"BDC" | b"DP" => (&mut used_lists, 1),
                    b"sc" | b"scn" | b"SC" | b"SCN" => {
                        (&mut painted, op.operands().len().saturating_sub(1))
                    }
                    _ => continue,
                };
                let Some(Object::Name(n)) = op.operands().get(at) else {
                    continue;
                };
                list.push(n.as_bytes().to_vec());
                if operator == b"Tf"
                    && let Some(font) = font_of(doc, &self.res, n.as_bytes())
                    && !kept.contains(font)
                {
                    kept.push(font.clone());
                }
                // A form without resources uses these too (D236).
                if operator == b"Do"
                    && let Some(x) = xobjects.get(n.as_bytes())
                    && let Ok(Object::Stream(form)) = doc.resolve(x)
                    && form.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Form")
                    && bare(x)
                {
                    streams.push((x.clone(), depth.saturating_add(1)));
                }
            }
        }
        // Kept anyway: no text went, or something couldn't be read.
        let unsure = !text_gone || !blind.is_empty();
        for id in &blind {
            unread.object(*id);
        }
        for key in [&b"XObject"[..], b"Shading", b"Font", b"Properties"] {
            let list = match key {
                b"Font" | b"Properties" if unsure => {
                    // Kept only because something couldn't be read.
                    if text_gone {
                        let d = self.sub(doc, key).unwrap_or_default();
                        let list = if key == b"Font" {
                            &used_fonts
                        } else {
                            &used_lists
                        };
                        let kept = d
                            .iter()
                            .filter(|(n, _)| !list.iter().any(|u| u.as_slice() == n.as_bytes()));
                        unread.kept = unread.kept.saturating_add(kept.count());
                    }
                    continue;
                }
                b"Font" => &used_fonts,
                b"Properties" => &used_lists,
                _ => &used,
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
        Ok(())
    }
}

/// The entry `name` of the `/Font` resources of `res`.
fn font_of<'a>(doc: &'a Document, res: &'a Dict, name: &[u8]) -> Option<&'a Object> {
    let fonts = doc.resolve(res.get(b"Font")?).ok()?.as_dict()?;
    fonts.get(name)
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
    doc.in_operation(|doc| redact_text_within(doc, page, rects))
}

fn redact_text_within(doc: &mut Document, page: &Page, rects: &[Rect]) -> Result<TextRedaction> {
    let mut t = Target::of_page(doc, page)?;
    let mut removed = Removed::new();
    match text_pass(doc, &mut t, rects, &mut removed)? {
        Some((ops, report)) => {
            t.ops = ops;
            // The fonts of text that is gone must go with it (D217).
            t.drop_unseen_patterns(doc, true);
            t.prune_resources(doc, true, &mut removed.unread)?;
            let used = shared::used(doc, page.id)?;
            doc.set_page_ops(page.id, &t.ops)?;
            set_resources(doc, page.id, t.res)?;
            tags::finish(doc, page.id, &removed)?;
            shared::prune(doc, used, &mut removed.unread)?;
            Ok(report)
        }
        None => Ok(TextRedaction::default()),
    }
}

/// The text pass over one stream's own operations: the new operations,
/// or `None` when nothing overlaps. Marked content around removed text is
/// noted in `removed` and loses its text keys in `t`.
pub(crate) fn text_pass(
    doc: &Document,
    t: &mut Target,
    rects: &[Rect],
    removed_content: &mut Removed,
) -> Result<Option<(Vec<Op>, TextRedaction)>> {
    let mut report = TextRedaction::default();
    if rects.is_empty() {
        return Ok(None);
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
        // Each glyph is compared with each rectangle.
        let compared = work::times(v.glyphs.len(), rects.len() as u64);
        if v.glyphs.is_empty() || doc.spend(compared).is_err() {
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
    })?;
    if plans.is_empty() {
        return Ok(None);
    }

    let spans = removed_content.spans;
    removed_content.hit(doc, t, &|i| plans.contains_key(&i));
    report.marked_content = removed_content.spans.saturating_sub(spans);
    let mut out: Vec<Item> = Vec::with_capacity(t.ops.len());
    for (index, op) in t.ops.iter().enumerate() {
        match plans.get(&index) {
            Some(plan) => {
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
    let reads = forms_reading_font(doc, t);
    Ok(Some((prune::prune(out, &reads), report)))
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
