//! The parts around the text: styles, numbering, fonts, settings and the
//! document's properties.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use super::super::model::{Block, Doc, Inline, Marker, Meta, Paragraph, RunStyle};
use super::section::number_format;
use super::xml;

/// The font of a document that names none.
const FALLBACK: &str = "Arial";
const W: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"";

/// The run properties a style gives, which runs need not repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Look {
    pub font: String,
    /// In half-points.
    pub size: i64,
    pub bold: bool,
    pub italic: bool,
    pub colour: u32,
}

/// The document's usual look and that of each heading level.
pub(super) struct Looks {
    normal: Look,
    headings: [Look; 6],
}

/// The name of the font at `index`, else of the first.
pub(super) fn font_name(doc: &Doc, index: usize) -> &str {
    doc.fonts
        .get(index)
        .or_else(|| doc.fonts.first())
        .map(|f| f.name.as_str())
        .filter(|n| n.chars().any(xml::allowed))
        .unwrap_or(FALLBACK)
}

/// Call `f` on each paragraph, those of cells and boxes too.
fn each_paragraph<'a>(blocks: &'a [Block], depth: usize, f: &mut dyn FnMut(&'a Paragraph)) {
    if depth > 8 {
        return;
    }
    for block in blocks {
        match block {
            Block::Paragraph(p) => {
                f(p);
                for inline in &p.content {
                    if let Inline::Box(b) = inline {
                        b.paragraphs.iter().for_each(&mut *f);
                    }
                }
            }
            Block::Table(t) => {
                for cell in t.rows.iter().flat_map(|r| &r.cells) {
                    each_paragraph(&cell.blocks, depth.saturating_add(1), f);
                }
            }
        }
    }
}

/// The value counted most; the least of those that tie.
fn most<K: Ord + Copy>(counts: &BTreeMap<K, usize>) -> Option<K> {
    counts
        .iter()
        .rev()
        .max_by_key(|&(_, &n)| n)
        .map(|(&k, _)| k)
}

impl Looks {
    pub(super) fn of(doc: &Doc) -> Looks {
        let mut fonts = BTreeMap::new();
        let mut sizes = BTreeMap::new();
        let mut first: [Option<RunStyle>; 6] = [None; 6];
        for section in &doc.sections {
            each_paragraph(&section.blocks, 0, &mut |p| {
                for inline in &p.content {
                    let Inline::Text { text, style, .. } = inline else {
                        continue;
                    };
                    let n = text.chars().count();
                    let font: &mut usize = fonts.entry(style.font).or_default();
                    *font = font.saturating_add(n);
                    let size: &mut usize = sizes.entry(xml::half_points(style.size)).or_default();
                    *size = size.saturating_add(n);
                    let level = p.heading.map(usize::from).and_then(|h| h.checked_sub(1));
                    if let Some(look) = level.and_then(|l| first.get_mut(l)) {
                        look.get_or_insert(*style);
                    }
                }
            });
        }
        let normal = Look {
            font: font_name(doc, most(&fonts).unwrap_or(0)).to_owned(),
            size: most(&sizes).unwrap_or(22),
            bold: false,
            italic: false,
            colour: 0,
        };
        // A level with no heading gets bold text a little larger.
        let percent = [160i64, 140, 120, 110, 100, 100];
        let headings = std::array::from_fn(|level| match first.get(level).copied().flatten() {
            Some(style) => Look {
                font: font_name(doc, style.font).to_owned(),
                size: xml::half_points(style.size),
                bold: style.bold,
                italic: style.italic,
                colour: style.colour & 0x00FF_FFFF,
            },
            None => Look {
                size: normal
                    .size
                    .saturating_mul(percent.get(level).copied().unwrap_or(100))
                    .saturating_div(100)
                    .min(3276),
                bold: true,
                ..normal.clone()
            },
        });
        Looks { normal, headings }
    }

    /// The look of a paragraph's style.
    pub(super) fn paragraph(&self, heading: Option<u8>) -> Look {
        heading
            .and_then(|h| self.headings.get(usize::from(h).checked_sub(1)?))
            .unwrap_or(&self.normal)
            .clone()
    }
}

/// `w:rFonts` naming one family for every script.
pub(super) fn run_fonts(name: &str) -> String {
    let name = xml::attr(name);
    format!(
        "<w:rFonts w:ascii=\"{name}\" w:hAnsi=\"{name}\" w:eastAsia=\"{name}\" w:cs=\"{name}\"/>"
    )
}

/// The run properties of a style that differ from the document's.
fn style_run(look: &Look, normal: &Look) -> String {
    let mut out = String::from("<w:rPr>");
    if look.font != normal.font {
        out.push_str(&run_fonts(&look.font));
    }
    if look.bold {
        out.push_str("<w:b/><w:bCs/>");
    }
    if look.italic {
        out.push_str("<w:i/><w:iCs/>");
    }
    if look.colour != normal.colour {
        let _ = write!(out, "<w:color w:val=\"{}\"/>", xml::colour(look.colour));
    }
    let size = look.size;
    let _ = write!(
        out,
        "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr>"
    );
    out
}

pub(super) fn styles(looks: &Looks) -> String {
    let normal = &looks.normal;
    let size = normal.size;
    let mut out = format!(
        "{}<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr>{}<w:sz w:val=\"{size}\"/>\
         <w:szCs w:val=\"{size}\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:widowControl w:val=\"0\"/>\
         <w:spacing w:before=\"0\" w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>\
         </w:pPr></w:pPrDefault></w:docDefaults>\
         <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/>\
         <w:qFormat/></w:style>",
        xml::DECLARATION,
        run_fonts(&normal.font)
    );
    for (i, look) in looks.headings.iter().enumerate() {
        let level = i.saturating_add(1);
        let _ = write!(
            out,
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\"><w:name w:val=\"heading {level}\"/>\
             <w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/>\
             <w:pPr><w:keepNext/><w:outlineLvl w:val=\"{i}\"/></w:pPr>{}</w:style>",
            style_run(look, normal)
        );
    }
    for (id, name) in [
        ("ListParagraph", "List Paragraph"),
        ("Header", "header"),
        ("Footer", "footer"),
    ] {
        let _ = write!(
            out,
            "<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{name}\"/>\
             <w:basedOn w:val=\"Normal\"/></w:style>"
        );
    }
    out.push_str(
        "<w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/>\
         <w:rPr><w:color w:val=\"0563C1\"/><w:u w:val=\"single\"/></w:rPr></w:style>\
         <w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/>\
         <w:semiHidden/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar>\
         <w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/>\
         <w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/>\
         </w:tblCellMar></w:tblPr></w:style></w:styles>",
    );
    out
}

/// The bullet to write for `c`. Symbol and Wingdings keep theirs in the
/// private use area, which other fonts can't show.
fn bullet(c: char) -> char {
    match c {
        '\u{F0A7}' => '▪',
        '\u{F0D8}' => '➢',
        '\u{E000}'..='\u{F8FF}' => '•',
        _ if c.is_control() || !xml::allowed(c) => '•',
        _ => c,
    }
}

/// Each list of the model as an abstract numbering and its instance; list
/// `i` is number `i + 1`.
pub(super) fn numbering(doc: &Doc) -> String {
    let mut out = format!("{}<w:numbering {W}>", xml::DECLARATION);
    let lists = || {
        doc.lists
            .iter()
            .enumerate()
            .filter(|(_, l)| !l.levels.is_empty())
    };
    for (i, list) in lists() {
        let kind = if list.levels.len() > 1 {
            "hybridMultilevel"
        } else {
            "singleLevel"
        };
        let _ = write!(
            out,
            "<w:abstractNum w:abstractNumId=\"{i}\"><w:multiLevelType w:val=\"{kind}\"/>"
        );
        for (level, shape) in list.levels.iter().take(9).enumerate() {
            let (start, format, text) = match &shape.marker {
                Marker::Bullet(c) => (1, "bullet", bullet(*c).to_string()),
                Marker::Number {
                    format,
                    start,
                    before,
                    after,
                } => {
                    // A `%` would name a level's number.
                    let around = |s: &str| s.chars().filter(|&c| c != '%').take(20).collect();
                    let (before, after): (String, String) = (around(before), around(after));
                    let n = level.saturating_add(1);
                    (
                        (*start).min(32_767),
                        number_format(*format),
                        format!("{before}%{n}{after}"),
                    )
                }
            };
            let _ = write!(
                out,
                "<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"{start}\"/><w:numFmt w:val=\"{format}\"/>\
                 <w:lvlText w:val=\"{}\"/><w:lvlJc w:val=\"left\"/><w:pPr>\
                 <w:ind w:left=\"{}\" w:hanging=\"{}\"/></w:pPr></w:lvl>",
                xml::attr(&text),
                xml::twips(shape.indent),
                xml::length(shape.hanging)
            );
        }
        out.push_str("</w:abstractNum>");
    }
    for (i, _) in lists() {
        let _ = write!(
            out,
            "<w:num w:numId=\"{}\"><w:abstractNumId w:val=\"{i}\"/></w:num>",
            i.saturating_add(1)
        );
    }
    out.push_str("</w:numbering>");
    out
}

pub(super) fn fonts(doc: &Doc) -> String {
    let mut out = format!("{}<w:fonts {W}>", xml::DECLARATION);
    let mut seen = HashSet::new();
    for (i, font) in doc.fonts.iter().enumerate() {
        let name = font_name(doc, i);
        if !seen.insert(name) {
            continue;
        }
        let (family, pitch) = match (font.mono, font.serif) {
            (true, _) => ("modern", "fixed"),
            (false, true) => ("roman", "variable"),
            (false, false) => ("swiss", "variable"),
        };
        let _ = write!(
            out,
            "<w:font w:name=\"{}\"><w:family w:val=\"{family}\"/><w:pitch w:val=\"{pitch}\"/></w:font>",
            xml::attr(name)
        );
    }
    if seen.is_empty() {
        let _ = write!(
            out,
            "<w:font w:name=\"{FALLBACK}\"><w:family w:val=\"swiss\"/><w:pitch w:val=\"variable\"/></w:font>"
        );
    }
    out.push_str("</w:fonts>");
    out
}

pub(super) fn settings(even_pages: bool) -> String {
    let even = if even_pages {
        "<w:evenAndOddHeaders/>"
    } else {
        ""
    };
    // Mode 15 is Word 2013 and on; older ones open it too.
    format!(
        "{}<w:settings {W}><w:defaultTabStop w:val=\"720\"/>{even}\
         <w:characterSpacingControl w:val=\"doNotCompress\"/><w:compat>\
         <w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"15\"/>\
         </w:compat></w:settings>",
        xml::DECLARATION
    )
}

/// Whether a date has the form `YYYY-MM-DDThh:mm:ssZ`.
fn w3c_date(date: &str) -> bool {
    date.len() == 20
        && date.bytes().zip(*b"0000-00-00T00:00:00Z").all(|(c, form)| {
            if form == b'0' {
                c.is_ascii_digit()
            } else {
                c == form
            }
        })
}

pub(super) fn core(meta: &Meta) -> String {
    let mut out = format!(
        "{}<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">",
        xml::DECLARATION
    );
    for (tag, value) in [
        ("dc:title", &meta.title),
        ("dc:subject", &meta.subject),
        ("dc:creator", &meta.author),
        ("cp:keywords", &meta.keywords),
    ] {
        // Word takes no property over 255 characters.
        let value: String = value
            .chars()
            .filter(|&c| xml::allowed(c))
            .take(255)
            .collect();
        if !value.is_empty() {
            let _ = write!(out, "<{tag}>");
            xml::text(&mut out, &value);
            let _ = write!(out, "</{tag}>");
        }
    }
    for (tag, date) in [("created", &meta.created), ("modified", &meta.modified)] {
        if let Some(date) = date.as_deref().filter(|d| w3c_date(d)) {
            let _ = write!(
                out,
                "<dcterms:{tag} xsi:type=\"dcterms:W3CDTF\">{date}</dcterms:{tag}>"
            );
        }
    }
    out.push_str("</cp:coreProperties>");
    out
}

pub(super) fn app() -> String {
    format!(
        "{}<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">\
         <Application>Quire</Application></Properties>",
        xml::DECLARATION
    )
}
