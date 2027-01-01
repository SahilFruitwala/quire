//! The body: each section's blocks, page setup, headers and footers.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::super::model::{Block, NumberFormat, Section};
use super::body::Place;
use super::{Part, Rels, Writer, xml};

/// The namespaces of the parts that hold text. None of them needs listing
/// in `mc:Ignorable`: `wps` is only used under `mc:Choice`.
const NAMESPACES: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
    xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
    xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
    xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
    xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\" \
    xmlns:wps=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\" \
    xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\"";

/// Most columns Word takes.
const MAX_COLUMNS: usize = 45;

pub(super) struct Body {
    pub document: String,
    pub parts: Vec<Part>,
    /// Whether even pages have their own headers and footers.
    pub even_pages: bool,
}

/// The header and footer parts made so far.
#[derive(Default)]
struct Furnishing {
    parts: Vec<Part>,
    /// The relationship of the part that holds this kind, XML and
    /// relationships.
    made: HashMap<(&'static str, String, String), usize>,
    /// How many headers and footers there are.
    count: [usize; 2],
}

/// `w:pgSz` to `w:textDirection`, in the order of `CT_SectPr`.
fn page_setup(out: &mut String, s: &Section) {
    let kind = if s.new_page { "nextPage" } else { "continuous" };
    let (width, height) = (xml::side(s.width), xml::side(s.height));
    let turned = if width > height {
        " w:orient=\"landscape\""
    } else {
        ""
    };
    // Room for at least the narrowest page between the margins.
    let pair = |a: f64, b: f64, side: i64| {
        let room = side.saturating_sub(144);
        let a = xml::length(a).min(room);
        (a, xml::length(b).min(room.saturating_sub(a)))
    };
    let [left, top, right, bottom] = s.margins;
    let (left, right) = pair(left, right, width);
    let (top, bottom) = pair(top, bottom, height);
    let _ = write!(
        out,
        "<w:type w:val=\"{kind}\"/><w:pgSz w:w=\"{width}\" w:h=\"{height}\"{turned}/>\
         <w:pgMar w:top=\"{top}\" w:right=\"{right}\" w:bottom=\"{bottom}\" w:left=\"{left}\" \
         w:header=\"{}\" w:footer=\"{}\" w:gutter=\"0\"/>",
        xml::length(s.header_at),
        xml::length(s.footer_at)
    );
    if let Some(numbering) = s.numbering {
        let format = number_format(numbering.format);
        let _ = write!(
            out,
            "<w:pgNumType w:fmt=\"{format}\" w:start=\"{}\"/>",
            numbering.start.min(i32::MAX as u32)
        );
    }
    if s.columns.len() > 1 {
        let columns = s.columns.len().min(MAX_COLUMNS);
        let _ = write!(out, "<w:cols w:num=\"{columns}\" w:equalWidth=\"0\">");
        for column in s.columns.iter().take(columns) {
            let _ = write!(
                out,
                "<w:col w:w=\"{}\" w:space=\"{}\"/>",
                xml::length(column.width).max(1),
                xml::length(column.gap)
            );
        }
        out.push_str("</w:cols>");
    } else {
        out.push_str("<w:cols w:space=\"720\"/>");
    }
    if s.vertical {
        out.push_str("<w:textDirection w:val=\"tbRl\"/>");
    }
}

pub(super) fn number_format(format: NumberFormat) -> &'static str {
    match format {
        NumberFormat::Decimal => "decimal",
        NumberFormat::LowerRoman => "lowerRoman",
        NumberFormat::UpperRoman => "upperRoman",
        NumberFormat::LowerLetter => "lowerLetter",
        NumberFormat::UpperLetter => "upperLetter",
    }
}

impl<'a> Writer<'a> {
    /// The XML of a header or footer, and its relationships.
    fn furniture_xml(&mut self, blocks: &'a [Block], place: Place) -> (String, Rels) {
        let root = if place == Place::Header {
            "w:hdr"
        } else {
            "w:ftr"
        };
        let outer = std::mem::take(&mut self.rels);
        let mut out = format!("{}<{root} {NAMESPACES}>", xml::DECLARATION);
        let blocks: Vec<&Block> = blocks.iter().collect();
        self.blocks(&mut out, &blocks, place, 0, "");
        let _ = write!(out, "</{root}>");
        (out, std::mem::replace(&mut self.rels, outer))
    }

    /// The relationship of the part holding `blocks`; parts that would be
    /// the same are one.
    fn furniture(&mut self, made: &mut Furnishing, blocks: &'a [Block], place: Place) -> usize {
        let (kind, at) = if place == Place::Header {
            ("header", 0)
        } else {
            ("footer", 1)
        };
        // Drawing ids differ from part to part, so parts are compared as
        // if each began at the first.
        let drawings = std::mem::replace(&mut self.drawings, 0);
        let (xml, rels) = self.furniture_xml(blocks, place);
        self.drawings = drawings;
        let key = (kind, xml, rels.xml());
        if let Some(&id) = made.made.get(&key) {
            return id;
        }
        let (xml, rels) = self.furniture_xml(blocks, place);
        let count = made.count.get_mut(at).map_or(1, |n| {
            *n = n.saturating_add(1);
            *n
        });
        let name = format!("{kind}{count}.xml");
        let id = self.rels.add(kind, name.clone(), false);
        made.parts.push(Part {
            name,
            kind,
            xml,
            rels,
        });
        made.made.insert(key, id);
        id
    }

    pub(super) fn body(&mut self) -> Body {
        let doc = self.doc;
        let even_pages = doc
            .sections
            .iter()
            .any(|s| s.header.even.is_some() || s.footer.even.is_some());
        let mut made = Furnishing::default();
        // Whether a header, and a footer, has been referenced.
        let mut begun = [false; 2];
        let mut out = format!("{}<w:document {NAMESPACES}><w:body>", xml::DECLARATION);
        let count = doc.sections.len();
        for (i, section) in doc.sections.iter().enumerate() {
            let mut setup = String::from("<w:sectPr>");
            let furniture = [
                (&section.header, Place::Header, "headerReference"),
                (&section.footer, Place::Footer, "footerReference"),
            ];
            for ((furniture, place, tag), begun) in furniture.into_iter().zip(&mut begun) {
                *begun |= !furniture.usual.is_empty() || furniture.even.is_some();
                // Word gives a section without a reference the one before,
                // so a section with no header must name an empty one.
                if !*begun {
                    continue;
                }
                let usual = self.furniture(&mut made, &furniture.usual, place);
                let _ = write!(setup, "<w:{tag} w:type=\"default\" r:id=\"rId{usual}\"/>");
                if even_pages {
                    let blocks = furniture.even.as_ref().unwrap_or(&furniture.usual);
                    let even = self.furniture(&mut made, blocks, place);
                    let _ = write!(setup, "<w:{tag} w:type=\"even\" r:id=\"rId{even}\"/>");
                }
            }
            page_setup(&mut setup, section);
            setup.push_str("</w:sectPr>");
            let blocks: Vec<&Block> = section.blocks.iter().collect();
            if i.saturating_add(1) < count {
                self.blocks(&mut out, &blocks, Place::Body, 0, &setup);
            } else {
                self.blocks(&mut out, &blocks, Place::Body, 0, "");
                out.push_str(&setup);
            }
        }
        if count == 0 {
            // An empty Letter page.
            out.push_str("<w:p/><w:sectPr>");
            page_setup(
                &mut out,
                &Section {
                    new_page: true,
                    width: 612.0,
                    height: 792.0,
                    margins: [72.0; 4],
                    header_at: 36.0,
                    footer_at: 36.0,
                    ..Section::default()
                },
            );
            out.push_str("</w:sectPr>");
        }
        out.push_str("</w:body></w:document>");
        Body {
            document: out,
            parts: made.parts,
            even_pages,
        }
    }
}
