//! Pictures and text boxes (DrawingML, ECMA-376 Part 1 sections 20.2 to
//! 20.4, and Word 2010's `wps` shapes).

use std::fmt::Write as _;

use super::super::model::{Float, Picture, Placed, TextBox, Wrap};
use super::body::Place;
use super::{Writer, xml};

/// The `relativeHeight` of the lowest drawing in front of the text.
const IN_FRONT: u32 = 251_658_240;
const PICTURE_URI: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const SHAPE_URI: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";

/// The file of the model's picture `index`, under `word/`.
pub(super) fn media_name(index: usize, jpeg: bool) -> String {
    let extension = if jpeg { "jpg" } else { "png" };
    format!("media/image{}.{extension}", index.saturating_add(1))
}

/// A drawing placed on the page.
struct Anchor {
    /// The top left and size in EMU.
    at: (i64, i64),
    size: (i64, i64),
    /// How far a turned shape reaches past its box, left and top.
    over: (i64, i64),
    behind: bool,
    square: bool,
    /// Placed from its column and paragraph.
    beside: bool,
}

impl Anchor {
    /// Wrap `graphic` in `wp:anchor`.
    fn write(&self, out: &mut String, id: u32, name: &str, graphic: &str) {
        let (x, y) = self.at;
        let (cx, cy) = self.size;
        let (l, t) = self.over;
        let behind = u8::from(self.behind);
        let height = if self.behind {
            id
        } else {
            IN_FRONT.saturating_add(id)
        };
        let side = if self.square { 114_300 } else { 0 };
        let wrap = if self.square {
            "<wp:wrapSquare wrapText=\"largest\"/>"
        } else {
            "<wp:wrapNone/>"
        };
        let (across, down) = if self.beside {
            ("column", "paragraph")
        } else {
            ("page", "page")
        };
        let _ = write!(
            out,
            "<w:drawing><wp:anchor distT=\"0\" distB=\"0\" distL=\"{side}\" distR=\"{side}\" simplePos=\"0\" \
             relativeHeight=\"{height}\" behindDoc=\"{behind}\" locked=\"0\" layoutInCell=\"1\" allowOverlap=\"1\">\
             <wp:simplePos x=\"0\" y=\"0\"/>\
             <wp:positionH relativeFrom=\"{across}\"><wp:posOffset>{x}</wp:posOffset></wp:positionH>\
             <wp:positionV relativeFrom=\"{down}\"><wp:posOffset>{y}</wp:posOffset></wp:positionV>\
             <wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"{l}\" t=\"{t}\" r=\"{l}\" b=\"{t}\"/>\
             {wrap}<wp:docPr id=\"{id}\" name=\"{name} {id}\"/><wp:cNvGraphicFramePr/>{graphic}</wp:anchor></w:drawing>"
        );
    }
}

fn picture_graphic(id: u32, rel: usize, (cx, cy): (i64, i64)) -> String {
    format!(
        "<a:graphic><a:graphicData uri=\"{PICTURE_URI}\"><pic:pic>\
         <pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"Picture {id}\"/><pic:cNvPicPr/></pic:nvPicPr>\
         <pic:blipFill><a:blip r:embed=\"rId{rel}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
         <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
         <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic>"
    )
}

impl<'a> Writer<'a> {
    /// The picture at `index`, if there is one with a file.
    pub(super) fn picture(&self, index: usize) -> Option<&'a Picture> {
        self.doc.pictures.get(index).filter(|p| !p.data.is_empty())
    }

    fn drawing_id(&mut self) -> u32 {
        self.drawings = self.drawings.saturating_add(1);
        self.drawings
    }

    pub(super) fn drawing(&mut self, out: &mut String, placed: &Placed, place: Place) {
        let Some(picture) = self.picture(placed.picture) else {
            return;
        };
        self.media.insert(placed.picture);
        let target = media_name(placed.picture, picture.jpeg);
        let rel = self.rels.add("image", target, false);
        let id = self.drawing_id();
        let size = (xml::extent(placed.width), xml::extent(placed.height));
        let graphic = picture_graphic(id, rel, size);
        out.push_str("<w:r>");
        // Nothing floats inside a text box.
        match placed.float.filter(|_| place != Place::Box) {
            Some(Float { x, y, wrap }) => {
                let anchor = Anchor {
                    at: (xml::emu(x), xml::emu(y)),
                    size,
                    over: (0, 0),
                    behind: wrap == Wrap::Behind,
                    square: matches!(wrap, Wrap::Square | Wrap::Beside),
                    beside: wrap == Wrap::Beside,
                };
                anchor.write(out, id, "Picture", &graphic);
            }
            None => {
                let (cx, cy) = size;
                let _ = write!(
                    out,
                    "<w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">\
                     <wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/>\
                     <wp:docPr id=\"{id}\" name=\"Picture {id}\"/><wp:cNvGraphicFramePr>\
                     <a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>\
                     {graphic}</wp:inline></w:drawing>"
                );
            }
        }
        out.push_str("</w:r>");
    }

    /// A text box as a `wps` shape without fill or line. There is no VML
    /// fallback: every reader this is for knows `wps` (Word 2010 on).
    pub(super) fn text_box(&mut self, out: &mut String, boxed: &'a TextBox) {
        let id = self.drawing_id();
        let mut inner = String::new();
        for p in &boxed.paragraphs {
            self.paragraph(&mut inner, p, Place::Box, "");
        }
        if inner.is_empty() {
            inner.push_str("<w:p/>");
        }
        let Stance { rect, turn, vert } = stance(boxed);
        let [x, y, width, height] = rect;
        let size = (xml::extent(width), xml::extent(height));
        let (cx, cy) = size;
        // A font a shade wider than the one drawn must not cost text: a lone
        // line never wraps, and nothing is ever clipped.
        let wrap = if boxed.wraps { "square" } else { "none" };
        let graphic = format!(
            "<a:graphic><a:graphicData uri=\"{SHAPE_URI}\"><wps:wsp><wps:cNvSpPr txBox=\"1\"/>\
             <wps:spPr><a:xfrm rot=\"{turn}\"><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
             <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/><a:ln><a:noFill/></a:ln></wps:spPr>\
             <wps:txbx><w:txbxContent>{inner}</w:txbxContent></wps:txbx>\
             <wps:bodyPr rot=\"0\" vert=\"{vert}\" wrap=\"{wrap}\" vertOverflow=\"overflow\" horzOverflow=\"overflow\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\" \
             anchor=\"t\" anchorCtr=\"0\"><a:noAutofit/></wps:bodyPr></wps:wsp></a:graphicData></a:graphic>"
        );
        let anchor = Anchor {
            at: (xml::emu(x), xml::emu(y)),
            size,
            over: overhang(size, turn),
            behind: false,
            square: false,
            beside: false,
        };
        out.push_str("<w:r><mc:AlternateContent><mc:Choice Requires=\"wps\">");
        anchor.write(out, id, "Text Box", &graphic);
        out.push_str("</mc:Choice></mc:AlternateContent></w:r>");
    }
}

/// How a text box is put on the page.
struct Stance {
    /// Left, top, width and height before `turn`.
    rect: [f64; 4],
    turn: i64,
    /// The direction of its text.
    vert: &'static str,
}

/// A quarter turn either way is a box standing upright with its text set
/// sideways, which more readers show than a turned box: LibreOffice leaves
/// the text of those level.
#[allow(clippy::arithmetic_side_effects)] // f64, and angles under a turn
fn stance(b: &TextBox) -> Stance {
    let turn = xml::angle(b.turn);
    let near = |degrees: i64| (turn - degrees * 60_000).abs() <= 60_000;
    let vert = if near(90) {
        "vert"
    } else if near(270) {
        "vert270"
    } else {
        return Stance {
            rect: [b.x, b.y, b.width, b.height],
            turn,
            vert: "horz",
        };
    };
    // The same centre, with the sides changed over.
    let shift = (b.width - b.height) / 2.0;
    Stance {
        rect: [b.x + shift, b.y - shift, b.height, b.width],
        turn: 0,
        vert,
    }
}

/// How far the corners of a turned box reach past it, left and top.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn overhang((cx, cy): (i64, i64), turn: i64) -> (i64, i64) {
    let (sin, cos) = (turn as f64 / 60_000.0).to_radians().sin_cos();
    let (w, h) = (cx as f64, cy as f64);
    let over = |turned: f64, side: f64| ((turned - side) / 2.0).max(0.0).round() as i64;
    (
        over(w * cos.abs() + h * sin.abs(), w),
        over(w * sin.abs() + h * cos.abs(), h),
    )
}
