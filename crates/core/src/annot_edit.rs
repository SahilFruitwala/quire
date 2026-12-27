//! Existing annotations (#135, D104): list them, edit them (regenerating
//! the appearance of the types [`Document::add_annotation`] draws), and
//! delete them with their popups and replies.

use crate::annots::{AnnotKind, Annotation, LineEnd, Point, STAMP_NAMES, dash_ok, takes_dash};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{decode_text, text_string};
use crate::metadata::pdf_date_to_iso;
use crate::object::{Dict, Name, ObjId, Object, PdfString};

/// An annotation on a page, as read.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AnnotInfo {
    pub id: ObjId,
    /// `/Subtype` ("Highlight", "Link", "Widget", …).
    pub subtype: String,
    /// `[x0 y0 x1 y1]` in default user space, normalised.
    pub rect: [f64; 4],
    /// `/F` (1 invisible, 2 hidden, 4 print, …).
    pub flags: i64,
    pub contents: Option<String>,
    /// `/T`.
    pub author: Option<String>,
    /// `/M` and `/CreationDate`, ISO 8601 when they parse.
    pub modified: Option<String>,
    pub created: Option<String>,
    /// The `/Popup` annotation.
    pub popup: Option<ObjId>,
    /// `/IRT`: the annotation this one replies to.
    pub reply_to: Option<ObjId>,
    /// For the types Quire draws (sticky notes, text markup, ink, shapes,
    /// lines, polygons, free text): geometry and style, ready to edit and
    /// pass to [`Document::update_annotation`].
    pub annotation: Option<Annotation>,
}

fn invalid(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.to_owned())
}

/// The name `k` of `d` as text.
fn text_name(doc: &Document, d: &Dict, k: &[u8]) -> Option<String> {
    let n = doc.get_key(d, k).ok()?.as_name()?;
    Some(String::from_utf8_lossy(n).into_owned())
}

/// Keys [`Document::build_annotation`] may write, cleared before a rebuild
/// so none is left over from the old version.
const BUILT: [&str; 19] = [
    "Rect",
    "C",
    "IC",
    "CA",
    "BS",
    "Border",
    "AP",
    "QuadPoints",
    "InkList",
    "L",
    "Vertices",
    "DA",
    "Contents",
    "LE",
    "BE",
    "CL",
    "IT",
    "RD",
    "Sy",
];

impl Document {
    fn number_of(&self, o: Option<&Object>) -> Option<f64> {
        match self.resolve(o?).ok()? {
            Object::Integer(i) => Some(*i as f64),
            Object::Real(r) if r.is_finite() => Some(*r),
            _ => None,
        }
    }

    fn numbers_of(&self, o: Option<&Object>) -> Vec<f64> {
        match o.and_then(|o| self.resolve(o).ok()) {
            Some(Object::Array(a)) => a
                .iter()
                .filter_map(|v| match self.resolve(v).ok()? {
                    Object::Integer(i) => Some(*i as f64),
                    Object::Real(r) if r.is_finite() => Some(*r),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// `d` as an [`Annotation`], when Quire draws its type.
    fn modelled(&self, d: &Dict, sub: &[u8], rect: [f64; 4]) -> Option<Annotation> {
        let pts = |v: Vec<f64>| -> Vec<Point> {
            v.as_chunks::<2>().0.iter().map(|[x, y]| (*x, *y)).collect()
        };
        let quads = || -> Vec<[Point; 4]> {
            pts(self.numbers_of(d.get(b"QuadPoints")))
                .as_chunks::<4>()
                .0
                .to_vec()
        };
        let text = |k: &[u8]| match self.get_key(d, k) {
            Ok(Object::String(s)) => Some(decode_text(&s.bytes)),
            _ => None,
        };
        let mut callouts = Vec::new();
        let kind = match sub {
            b"Text" => AnnotKind::Note((rect[0], rect[1])),
            b"Highlight" => AnnotKind::Highlight(quads()),
            b"Underline" => AnnotKind::Underline(quads()),
            b"StrikeOut" => AnnotKind::StrikeOut(quads()),
            b"Squiggly" => AnnotKind::Squiggly(quads()),
            b"Ink" => AnnotKind::Ink(match self.get_key(d, b"InkList") {
                Ok(Object::Array(a)) => a.iter().map(|s| pts(self.numbers_of(Some(s)))).collect(),
                _ => Vec::new(),
            }),
            b"Square" => AnnotKind::Square(rect),
            b"Circle" => AnnotKind::Circle(rect),
            b"Stamp" | b"Caret" if d.get(b"C").is_none() => return None,
            b"Stamp" => match text_name(self, d, b"Name") {
                Some(n) if STAMP_NAMES.contains(&n.as_str()) => AnnotKind::Stamp { rect, name: n },
                _ => return None,
            },
            b"Caret" => AnnotKind::Caret {
                rect,
                paragraph: text_name(self, d, b"Sy").as_deref() == Some("P"),
            },
            b"Line" => match self.numbers_of(d.get(b"L"))[..] {
                [a, b, c, e] => AnnotKind::Line((a, b), (c, e)),
                _ => return None,
            },
            b"Polygon" => AnnotKind::Polygon(pts(self.numbers_of(d.get(b"Vertices")))),
            b"PolyLine" => AnnotKind::PolyLine(pts(self.numbers_of(d.get(b"Vertices")))),
            b"FreeText" => {
                // The size before `Tf` in /DA.
                let da = text(b"DA").unwrap_or_default();
                let words: Vec<&str> = da.split_whitespace().collect();
                let size = words
                    .iter()
                    .position(|w| *w == "Tf")
                    .and_then(|i| words.get(i.checked_sub(1)?))
                    .and_then(|w| w.parse::<f64>().ok())
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .unwrap_or(12.0);
                let cl = pts(self.numbers_of(d.get(b"CL")));
                let callout = text_name(self, d, b"IT").as_deref() == Some("FreeTextCallout")
                    && matches!(cl.len(), 2 | 3);
                let mut rect = rect;
                if callout && let [l, t, r, b] = self.numbers_of(d.get(b"RD"))[..] {
                    rect = [rect[0] + l, rect[1] + b, rect[2] - r, rect[3] - t];
                }
                callouts = if callout { cl } else { Vec::new() };
                AnnotKind::FreeText {
                    rect,
                    text: text(b"Contents").unwrap_or_default(),
                    size,
                }
            }
            _ => return None,
        };
        let rgb = |k: &[u8]| match self.numbers_of(d.get(k))[..] {
            [r, g, b] => Some([r, g, b]),
            _ => None,
        };
        let mut a = Annotation::new(kind);
        a.callout = callouts;
        // `/LE`: a name, or two names (line, polyline) for the start and end.
        let le = |o: Option<&Object>| match o.and_then(|o| self.resolve(o).ok()) {
            Some(Object::Name(n)) => LineEnd::from_name(n.as_bytes()).map(|e| [e, LineEnd::None]),
            Some(Object::Array(v)) => {
                let one = |i: usize| {
                    v.get(i)
                        .and_then(|o| self.resolve(o).ok())
                        .and_then(Object::as_name)
                        .and_then(LineEnd::from_name)
                        .unwrap_or_default()
                };
                Some([one(0), one(1)])
            }
            _ => None,
        };
        a.line_ends = le(d.get(b"LE")).unwrap_or_default();
        // Cloudy border: `/BE /S /C`, intensity `/I`.
        if let Some(be) = self.get_key(d, b"BE").ok().and_then(Object::as_dict)
            && be
                .get(b"S")
                .and_then(|o| self.resolve(o).ok())
                .and_then(Object::as_name)
                == Some(b"C")
        {
            a.cloud = self
                .number_of(be.get(b"I"))
                .map_or(1, |i| i.round().clamp(1.0, 2.0) as u8);
        }
        if let Some(c) = rgb(b"C") {
            a.color = c;
        }
        a.fill = rgb(b"IC");
        a.opacity = self.number_of(d.get(b"CA")).unwrap_or(1.0);
        let bs = self.get_key(d, b"BS").ok().and_then(Object::as_dict);
        a.width = bs
            .and_then(|b| self.number_of(b.get(b"W")))
            .or_else(|| self.numbers_of(d.get(b"Border")).get(2).copied())
            .unwrap_or(1.0);
        // `/BS /S /D` and its `/D` (3 when absent); without a `/BS`, the
        // dash array of `/Border`.
        if takes_dash(&a) {
            a.dash = match bs {
                Some(bs) => {
                    let style = bs.get(b"S").and_then(|o| self.resolve(o).ok());
                    if style.and_then(Object::as_name) != Some(b"D") {
                        Vec::new()
                    } else if bs.get(b"D").is_some() {
                        self.numbers_of(bs.get(b"D"))
                    } else {
                        vec![3.0]
                    }
                }
                None => match self.get_key(d, b"Border") {
                    Ok(Object::Array(b)) => self.numbers_of(b.get(3)),
                    _ => Vec::new(),
                },
            };
            if !dash_ok(&a.dash) {
                a.dash.clear();
            }
        }
        a.author = text(b"T");
        a.contents = text(b"Contents");
        a.modified = text(b"M");
        Some(a)
    }

    /// The annotations of page `page` (0-based), in `/Annots` order. Only
    /// annotations held by reference are listed (they have an id).
    pub fn annotations(&self, page: usize) -> Result<Vec<AnnotInfo>> {
        let (_, annots) = self.page_annots(page)?;
        let mut out = Vec::new();
        for a in &annots {
            let Object::Ref(id) = a else { continue };
            let Some(d) = self.get(*id).ok().and_then(Object::as_dict) else {
                continue;
            };
            let sub = self
                .get_key(d, b"Subtype")
                .ok()
                .and_then(Object::as_name)
                .unwrap_or_default();
            let rect = match self.numbers_of(d.get(b"Rect"))[..] {
                [a, b, c, e] => [a.min(c), b.min(e), a.max(c), b.max(e)],
                _ => [0.0; 4],
            };
            let text = |k: &[u8]| match self.get_key(d, k) {
                Ok(Object::String(s)) => Some(decode_text(&s.bytes)),
                _ => None,
            };
            let reference = |k: &[u8]| match d.get(k) {
                Some(Object::Ref(r)) => Some(*r),
                _ => None,
            };
            out.push(AnnotInfo {
                id: *id,
                subtype: String::from_utf8_lossy(sub).into_owned(),
                rect,
                flags: self
                    .get_key(d, b"F")
                    .ok()
                    .and_then(Object::as_integer)
                    .unwrap_or(0),
                contents: text(b"Contents"),
                author: text(b"T"),
                modified: text(b"M").and_then(|m| pdf_date_to_iso(&m)),
                created: text(b"CreationDate").and_then(|m| pdf_date_to_iso(&m)),
                popup: reference(b"Popup"),
                reply_to: reference(b"IRT"),
                annotation: self.modelled(d, sub, rect),
            });
        }
        Ok(out)
    }

    /// The annotation `id` on page `page`, found by object number: its
    /// reference in `/Annots` and its dictionary.
    pub(crate) fn find_annot(&self, page: usize, id: ObjId) -> Result<(ObjId, ObjId, Dict)> {
        let (pg, annots) = self.page_annots(page)?;
        annots
            .iter()
            .find_map(|a| match a {
                Object::Ref(r) if r.num == id.num => {
                    Some((*r, self.get(*r).ok()?.as_dict()?.clone()))
                }
                _ => None,
            })
            .map(|(r, d)| (pg, r, d))
            .ok_or_else(|| invalid("no annotation with that id on this page"))
    }

    /// Replace annotation `id` on page `page` with `annot` and regenerate
    /// its appearance. The type must be the one it has (a highlight stays
    /// a highlight); keys Quire doesn't model (`/NM`, `/Popup`, `/IRT`,
    /// `/F`, `/CreationDate`, …) are kept.
    pub fn update_annotation(&mut self, page: usize, id: ObjId, annot: &Annotation) -> Result<()> {
        let (pg, r, old) = self.find_annot(page, id)?;
        let built = self.build_annotation(pg, annot)?;
        if old.get(b"Subtype") != built.get(b"Subtype") {
            return Err(invalid("an annotation keeps its type"));
        }
        let mut d = old;
        for k in BUILT {
            d.remove(k.as_bytes());
        }
        // A stamp's name goes with its words.
        if built.get(b"Subtype").and_then(Object::as_name) == Some(b"Stamp") {
            d.remove(b"Name");
        }
        for (k, v) in built.iter() {
            // Its flags, page, type and a sticky note's icon stay; the rest
            // is rebuilt.
            if matches!(k.as_bytes(), b"F" | b"P" | b"Type" | b"Name")
                && d.get(k.as_bytes()).is_some()
            {
                continue;
            }
            d.insert(k.clone(), v.clone());
        }
        self.set(r, Object::Dict(d));
        Ok(())
    }

    /// Set the text fields of annotation `id` on page `page`, any type:
    /// `/Contents`, `/T` (author) and `/M` (a PDF date string). `None`
    /// leaves a field as it is and an empty string removes it. The
    /// appearance isn't regenerated; for a free text annotation, whose
    /// contents are drawn, use [`Document::update_annotation`].
    pub fn set_annotation_text(
        &mut self,
        page: usize,
        id: ObjId,
        contents: Option<&str>,
        author: Option<&str>,
        modified: Option<&str>,
    ) -> Result<()> {
        let (_, r, mut d) = self.find_annot(page, id)?;
        for (k, v) in [("Contents", contents), ("T", author), ("M", modified)] {
            match v {
                Some("") => {
                    d.remove(k.as_bytes());
                }
                Some(t) if k == "M" => {
                    d.insert(
                        Name::from(k),
                        Object::String(PdfString {
                            bytes: t.as_bytes().to_vec(),
                            hex: false,
                        }),
                    );
                }
                Some(t) => {
                    d.insert(Name::from(k), text_string(t));
                }
                None => {}
            }
        }
        self.set(r, Object::Dict(d));
        Ok(())
    }

    /// Delete annotation `id` from page `page`, with its popup and the
    /// replies to it (and theirs). Form widgets can't be deleted here:
    /// they belong to form fields.
    pub fn delete_annotation(&mut self, page: usize, id: ObjId) -> Result<()> {
        let (pg, r, d) = self.find_annot(page, id)?;
        if self.get_key(&d, b"Subtype").ok().and_then(Object::as_name) == Some(b"Widget") {
            return Err(invalid(
                "form widgets belong to form fields and aren't deleted here",
            ));
        }
        let (_, mut annots) = self.page_annots(page)?;
        // Grow the set: popups whose /Parent, and replies whose /IRT, is
        // in it.
        let mut gone = vec![r];
        loop {
            let before = gone.len();
            for a in &annots {
                let Object::Ref(x) = a else { continue };
                if gone.contains(x) {
                    continue;
                }
                let Some(ad) = self.get(*x).ok().and_then(Object::as_dict) else {
                    continue;
                };
                let points_in =
                    |k: &[u8]| matches!(ad.get(k), Some(Object::Ref(p)) if gone.contains(p));
                if points_in(b"Parent") || points_in(b"IRT") {
                    gone.push(*x);
                }
            }
            if gone.len() == before {
                break;
            }
        }
        annots.retain(|a| !matches!(a, Object::Ref(x) if gone.contains(x)));
        self.set_annots(pg, annots)
    }
}
