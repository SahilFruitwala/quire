//! Blocks, paragraphs and runs.

use std::fmt::Write as _;

use super::super::model::{
    Align, Block, Border, Inline, Link, ListLevel, Paragraph, RunStyle, Script, TabKind,
};
use super::styles::{Look, font_name, run_fonts};
use super::{Writer, xml};

/// Most tab stops of a paragraph.
const MAX_TABS: usize = 64;

/// Which part, or piece of one, is being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// The body, its table cells included.
    Body,
    Header,
    Footer,
    /// A text box.
    Box,
}

impl Place {
    /// The style every paragraph there takes.
    fn style(self) -> Option<&'static str> {
        match self {
            Place::Header => Some("Header"),
            Place::Footer => Some("Footer"),
            Place::Body | Place::Box => None,
        }
    }

    fn furniture(self) -> bool {
        self.style().is_some()
    }
}

/// A paragraph that takes a height of `line` twips and no more; `section`
/// ends a section with it.
pub(super) fn spacer(out: &mut String, line: i64, section: &str) {
    let _ = write!(
        out,
        "<w:p><w:pPr><w:spacing w:line=\"{line}\" w:lineRule=\"exact\"/>{section}</w:pPr></w:p>"
    );
}

/// One point, the least paragraph that keeps tables apart.
pub(super) const THIN: i64 = 20;

/// Whether a bookmark's name is one Word takes.
fn bookmark_name(name: &str) -> bool {
    (1..=40).contains(&name.chars().count())
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_numeric())
}

/// The style of a run without what shouldn't spread to tabs and markers.
fn plain(style: RunStyle) -> RunStyle {
    RunStyle {
        underline: false,
        strike: false,
        shade: None,
        script: Script::Normal,
        ..style
    }
}

/// A run of `inner`.
fn run(out: &mut String, properties: &str, inner: &str) {
    let _ = write!(out, "<w:r>{properties}{inner}</w:r>");
}

/// The characters of a run, its tabs and line ends as elements.
fn characters(text: &str) -> String {
    let mut out = String::new();
    let mut from = 0;
    let piece = |out: &mut String, text: &str| {
        if text.chars().any(|c| c != '\r' && xml::allowed(c)) {
            out.push_str("<w:t xml:space=\"preserve\">");
            for part in text.split('\r') {
                xml::text(out, part);
            }
            out.push_str("</w:t>");
        }
    };
    for (at, c) in text.match_indices(['\t', '\n']) {
        piece(&mut out, text.get(from..at).unwrap_or_default());
        out.push_str(if c == "\t" { "<w:tab/>" } else { "<w:br/>" });
        from = at.saturating_add(1);
    }
    piece(&mut out, text.get(from..).unwrap_or_default());
    out
}

fn border(out: &mut String, side: &str, rule: Option<Border>) {
    if let Some(rule) = rule {
        let _ = write!(
            out,
            "<w:{side} w:val=\"single\" w:sz=\"{}\" w:space=\"1\" w:color=\"{}\"/>",
            xml::eighths(rule.width),
            xml::colour(rule.colour)
        );
    }
}

pub(super) fn shading(out: &mut String, fill: Option<u32>) {
    if let Some(fill) = fill {
        let _ = write!(
            out,
            "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{}\"/>",
            xml::colour(fill)
        );
    }
}

/// The text runs of a paragraph being gathered: neighbours that look alike
/// and lead to the same place are written as one.
#[derive(Default)]
struct Pending<'a> {
    text: String,
    style: RunStyle,
    link: Option<&'a Link>,
    /// Whether a `w:hyperlink` element is open.
    linked: bool,
}

impl<'a> Writer<'a> {
    /// Write `blocks`, ending with a paragraph, as a cell, header or body
    /// must. `section` is the `sectPr` that ends with the last of them.
    pub(super) fn blocks(
        &mut self,
        out: &mut String,
        blocks: &[&'a Block],
        place: Place,
        depth: usize,
        section: &str,
    ) {
        let mut table_last = false;
        let mut shown = blocks
            .iter()
            .filter(|b| !matches!(b, Block::Table(t) if t.rows.is_empty() || depth >= 8))
            .peekable();
        let empty = shown.peek().is_none();
        let mut ended = false;
        while let Some(block) = shown.next() {
            match block {
                Block::Paragraph(p) => {
                    let section = if shown.peek().is_none() { section } else { "" };
                    ended |= !section.is_empty();
                    self.paragraph(out, p, place, section);
                    table_last = false;
                }
                Block::Table(t) => {
                    // Without a paragraph between them, Word makes one
                    // table of two.
                    let before = xml::length(t.before);
                    if before > 0 {
                        spacer(out, before, "");
                    } else if table_last {
                        spacer(out, THIN, "");
                    }
                    self.table(out, t, place, depth);
                    table_last = true;
                }
            }
        }
        if !section.is_empty() && !ended {
            spacer(out, THIN, section);
        } else if table_last {
            spacer(out, THIN, "");
        } else if empty && section.is_empty() {
            match place.style() {
                Some(style) => {
                    let _ = write!(
                        out,
                        "<w:p><w:pPr><w:pStyle w:val=\"{style}\"/></w:pPr></w:p>"
                    );
                }
                None => out.push_str("<w:p/>"),
            }
        }
    }

    /// The list a paragraph is an item of, its number, level and look there.
    fn list(&self, p: &Paragraph) -> Option<(usize, usize, &'a ListLevel)> {
        let (list, level) = p.list?;
        let levels = &self.doc.lists.get(list)?.levels;
        let level = usize::from(level).min(levels.len().checked_sub(1)?).min(8);
        Some((list.saturating_add(1), level, levels.get(level)?))
    }

    pub(super) fn paragraph(
        &mut self,
        out: &mut String,
        p: &'a Paragraph,
        place: Place,
        section: &str,
    ) {
        let heading = p.heading.filter(|h| (1..=6).contains(h));
        let base = self.looks.paragraph(heading.filter(|_| !place.furniture()));
        let first = p.content.iter().find_map(|i| match i {
            Inline::Text { style, .. } | Inline::PageNumber(style) => Some(plain(*style)),
            _ => None,
        });
        let properties = self.paragraph_properties(p, place, &base, first, section);
        out.push_str("<w:p>");
        if !properties.is_empty() {
            let _ = write!(out, "<w:pPr>{properties}</w:pPr>");
        }
        let mut marks = Vec::new();
        if !place.furniture() {
            for name in &p.bookmarks {
                if bookmark_name(name) && self.names.insert(name) {
                    let id = self.bookmarks;
                    self.bookmarks = id.saturating_add(1);
                    let _ = write!(out, "<w:bookmarkStart w:id=\"{id}\" w:name=\"{name}\"/>");
                    marks.push(id);
                }
            }
        }
        self.content(out, &p.content, place, &base, first);
        for id in marks {
            let _ = write!(out, "<w:bookmarkEnd w:id=\"{id}\"/>");
        }
        out.push_str("</w:p>");
    }

    /// The inside of `w:pPr`, in the order of `CT_PPr`.
    fn paragraph_properties(
        &self,
        p: &Paragraph,
        place: Place,
        base: &Look,
        first: Option<RunStyle>,
        section: &str,
    ) -> String {
        let mut out = String::new();
        let list = self.list(p);
        let heading = p.heading.filter(|h| (1..=6).contains(h));
        if let Some(style) = place.style() {
            let _ = write!(out, "<w:pStyle w:val=\"{style}\"/>");
        } else if let Some(level) = heading {
            let _ = write!(out, "<w:pStyle w:val=\"Heading{level}\"/>");
        } else if list.is_some() {
            out.push_str("<w:pStyle w:val=\"ListParagraph\"/>");
        }
        if p.page_break && place == Place::Body {
            out.push_str("<w:pageBreakBefore/>");
        }
        if let Some((number, level, _)) = list {
            let _ = write!(
                out,
                "<w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"{number}\"/></w:numPr>"
            );
        }
        if p.rule_above.is_some() || p.rule_below.is_some() {
            out.push_str("<w:pBdr>");
            border(&mut out, "top", p.rule_above);
            border(&mut out, "bottom", p.rule_below);
            out.push_str("</w:pBdr>");
        }
        shading(&mut out, p.shade);
        if !p.tabs.is_empty() {
            out.push_str("<w:tabs>");
            for tab in p.tabs.iter().take(MAX_TABS) {
                let kind = match tab.kind {
                    TabKind::Start => "left",
                    TabKind::Center => "center",
                    TabKind::End => "right",
                };
                let leader = if tab.dots { " w:leader=\"dot\"" } else { "" };
                let at = xml::twips(tab.at);
                let _ = write!(out, "<w:tab w:val=\"{kind}\"{leader} w:pos=\"{at}\"/>");
            }
            out.push_str("</w:tabs>");
        }
        if p.rtl {
            out.push_str("<w:bidi/>");
        }
        self.spacing(&mut out, p, place);
        indents(&mut out, p, list.map(|l| l.2));
        // In transitional WordprocessingML, Word reads "left" and "right"
        // of `jc` (and of `ind` and tabs) as the start and end edges: under
        // `bidi` "left" is the right side. So the model's edges need no
        // mirroring, and the start edge needs no `jc` at all.
        let align = match p.align {
            Align::Start => None,
            Align::Center => Some("center"),
            Align::End => Some("right"),
            Align::Justify => Some("both"),
        };
        if let Some(align) = align {
            let _ = write!(out, "<w:jc w:val=\"{align}\"/>");
        }
        // A list's marker is drawn with the paragraph mark's properties.
        if list.is_some()
            && let Some(mut style) = first
        {
            style.rtl = p.rtl;
            out.push_str(&self.run_properties(&style, base, false));
        }
        out.push_str(section);
        out
    }

    fn spacing(&self, out: &mut String, p: &Paragraph, place: Place) {
        let (before, after) = (xml::length(p.before), xml::length(p.after));
        // An exact height would cut off a picture standing in the line.
        let pictured = p.content.iter().any(|i| {
            matches!(i, Inline::Picture(placed)
                if (placed.float.is_none() || place == Place::Box)
                    && self.picture(placed.picture).is_some())
        });
        let line = p
            .pitch
            .filter(|v| !pictured && v.is_finite() && *v > 0.0)
            .map(|v| xml::length(v).max(1));
        if before == 0 && after == 0 && line.is_none() {
            return;
        }
        out.push_str("<w:spacing");
        if before > 0 {
            let _ = write!(out, " w:before=\"{before}\"");
        }
        if after > 0 {
            let _ = write!(out, " w:after=\"{after}\"");
        }
        if let Some(line) = line {
            let _ = write!(out, " w:line=\"{line}\" w:lineRule=\"exact\"");
        }
        out.push_str("/>");
    }

    /// `w:rPr` with what differs from `base`, in the order of `CT_RPr`;
    /// empty when nothing does. A link keeps the look it had in the PDF, so
    /// what the Hyperlink style would change is written out.
    pub(super) fn run_properties(&self, style: &RunStyle, base: &Look, linked: bool) -> String {
        let mut out = String::new();
        if linked {
            out.push_str("<w:rStyle w:val=\"Hyperlink\"/>");
        }
        let font = font_name(self.doc, style.font);
        if font != base.font {
            out.push_str(&run_fonts(font));
        }
        for (name, on, usual) in [
            ("b", style.bold, base.bold),
            ("i", style.italic, base.italic),
        ] {
            if on != usual {
                let off = if on { "" } else { " w:val=\"0\"" };
                let _ = write!(out, "<w:{name}{off}/><w:{name}Cs{off}/>");
            }
        }
        if style.strike {
            out.push_str("<w:strike/>");
        }
        if style.colour != base.colour || linked {
            let _ = write!(out, "<w:color w:val=\"{}\"/>", xml::colour(style.colour));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped
        let percent = (style.scale * 100.0).round().clamp(1.0, 600.0) as u32;
        if percent != 100 {
            let _ = write!(out, "<w:w w:val=\"{percent}\"/>");
        }
        let size = xml::half_points(style.size);
        if size != base.size {
            let _ = write!(out, "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/>");
        }
        if style.underline {
            out.push_str("<w:u w:val=\"single\"/>");
        } else if linked {
            out.push_str("<w:u w:val=\"none\"/>");
        }
        shading(&mut out, style.shade);
        match style.script {
            Script::Normal => {}
            Script::Super => out.push_str("<w:vertAlign w:val=\"superscript\"/>"),
            Script::Sub => out.push_str("<w:vertAlign w:val=\"subscript\"/>"),
        }
        if style.rtl {
            out.push_str("<w:rtl/>");
        }
        if out.is_empty() {
            out
        } else {
            format!("<w:rPr>{out}</w:rPr>")
        }
    }

    /// The opening tag of the hyperlink a link makes; `None` for one that
    /// stays plain text.
    fn hyperlink(&mut self, link: &Link) -> Option<String> {
        let to = match link {
            Link::Web(uri) => {
                let id = self.rels.add("hyperlink", xml::web_target(uri)?, true);
                format!("r:id=\"rId{id}\"")
            }
            Link::Bookmark(name) => {
                if !bookmark_name(name) {
                    return None;
                }
                format!("w:anchor=\"{name}\"")
            }
        };
        Some(format!("<w:hyperlink {to} w:history=\"1\">"))
    }

    /// Write the gathered text, and close or open hyperlinks for `link`.
    fn flush(
        &mut self,
        out: &mut String,
        pending: &mut Pending<'a>,
        link: Option<&'a Link>,
        base: &Look,
    ) {
        let inner = characters(&pending.text);
        if !inner.is_empty() {
            let properties = self.run_properties(&pending.style, base, pending.linked);
            run(out, &properties, &inner);
        }
        pending.text.clear();
        if link != pending.link {
            if pending.linked {
                out.push_str("</w:hyperlink>");
            }
            let open = link.and_then(|l| self.hyperlink(l));
            pending.linked = open.is_some();
            out.push_str(open.as_deref().unwrap_or_default());
            pending.link = link;
        }
    }

    fn content(
        &mut self,
        out: &mut String,
        content: &'a [Inline],
        place: Place,
        base: &Look,
        first: Option<RunStyle>,
    ) {
        // Tabs and breaks look like the paragraph's text.
        let usual = first
            .map(|s| self.run_properties(&s, base, false))
            .unwrap_or_default();
        let mut pending = Pending::default();
        for inline in content {
            if let Inline::Text { text, style, link } = inline {
                if link.as_ref() != pending.link || *style != pending.style {
                    self.flush(out, &mut pending, link.as_ref(), base);
                    pending.style = *style;
                }
                pending.text.push_str(text);
                continue;
            }
            self.flush(out, &mut pending, None, base);
            match inline {
                Inline::Tab => run(out, &usual, "<w:tab/>"),
                Inline::LineBreak => run(out, &usual, "<w:br/>"),
                Inline::ColumnBreak if place == Place::Body => {
                    run(out, "", "<w:br w:type=\"column\"/>");
                }
                Inline::PageNumber(style) => {
                    let properties = self.run_properties(style, base, false);
                    for inner in [
                        "<w:fldChar w:fldCharType=\"begin\"/>",
                        "<w:instrText xml:space=\"preserve\"> PAGE </w:instrText>",
                        "<w:fldChar w:fldCharType=\"separate\"/>",
                        "<w:t>1</w:t>",
                        "<w:fldChar w:fldCharType=\"end\"/>",
                    ] {
                        run(out, &properties, inner);
                    }
                }
                Inline::Picture(placed) => self.drawing(out, placed, place),
                // Word takes no box inside a box.
                Inline::Box(boxed) if place != Place::Box => self.text_box(out, boxed),
                Inline::Text { .. } | Inline::ColumnBreak | Inline::Box(_) => {}
            }
        }
        self.flush(out, &mut pending, None, base);
    }
}

/// `w:ind`; a list item says only where it differs from its level.
fn indents(out: &mut String, p: &Paragraph, level: Option<&ListLevel>) {
    let (usual_start, usual_first) = level.map_or((0, 0), |l| {
        (
            xml::twips(l.indent),
            0i64.saturating_sub(xml::length(l.hanging)),
        )
    });
    let (start, end, first) = (
        xml::twips(p.indent),
        xml::twips(p.indent_end),
        xml::twips(p.first_line),
    );
    let mut inner = String::new();
    if start != usual_start {
        let _ = write!(inner, " w:left=\"{start}\"");
    }
    if end != 0 {
        let _ = write!(inner, " w:right=\"{end}\"");
    }
    if first != usual_first {
        if first < 0 {
            let _ = write!(inner, " w:hanging=\"{}\"", first.unsigned_abs());
        } else {
            let _ = write!(inner, " w:firstLine=\"{first}\"");
        }
    }
    if !inner.is_empty() {
        let _ = write!(out, "<w:ind{inner}/>");
    }
}
