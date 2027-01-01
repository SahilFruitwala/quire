//! The package written from models made by hand.

#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use std::collections::{HashMap, HashSet};

use super::super::model::{
    Align, Block, Border, Cell, Column, Doc, Float, Font, Furniture, Inline, Link, List, ListLevel,
    Marker, Meta, NumberFormat, PageNumbers, Paragraph, Picture, Placed, Row, RunStyle, Script,
    Section, Tab, TabKind, Table, TextBox, VAlign, Wrap,
};
use super::{write, xml};
use crate::formats::zip;

/// An element of a part.
#[derive(Debug, Default)]
struct El {
    name: String,
    attrs: HashMap<String, String>,
    children: Vec<El>,
    text: String,
}

impl El {
    fn attr(&self, name: &str) -> &str {
        self.attrs.get(name).map_or("", String::as_str)
    }

    /// This element and all under it named `name`.
    fn all<'a>(&'a self, name: &str) -> Vec<&'a El> {
        let mut out = Vec::new();
        if self.name == name {
            out.push(self);
        }
        for child in &self.children {
            out.extend(child.all(name));
        }
        out
    }

    fn child(&self, name: &str) -> Option<&El> {
        self.children.iter().find(|c| c.name == name)
    }

    /// The text of the `w:t` under it.
    fn words(&self) -> String {
        self.all("w:t").iter().map(|t| t.text.as_str()).collect()
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let end = at + rest[at..].find(';').expect("an entity ends");
        out.push(match &rest[at + 1..end] {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            n => char::from_u32(n.strip_prefix('#').unwrap().parse().unwrap()).unwrap(),
        });
        rest = &rest[end + 1..];
    }
    out + rest
}

/// Read a part, failing on anything that isn't well formed.
fn parse(text: &str) -> El {
    assert!(text.chars().all(xml::allowed), "a forbidden character");
    let body = text.strip_prefix(xml::DECLARATION).expect("a declaration");
    let mut open = vec![El::default()];
    let mut rest = body;
    while !rest.is_empty() {
        let Some(tag) = rest.strip_prefix('<') else {
            let end = rest.find('<').unwrap_or(rest.len());
            assert!(!rest[..end].contains('>'), "a bare >");
            open.last_mut()
                .unwrap()
                .text
                .push_str(&unescape(&rest[..end]));
            rest = &rest[end..];
            continue;
        };
        let end = tag.find('>').expect("a tag ends");
        let mut inner = &tag[..end];
        rest = &tag[end + 1..];
        if let Some(name) = inner.strip_prefix('/') {
            let el = open.pop().unwrap();
            assert_eq!(el.name, name, "tags nest");
            open.last_mut().unwrap().children.push(el);
            continue;
        }
        let empty = inner.ends_with('/');
        inner = inner.trim_end_matches('/');
        let (name, mut attrs) = inner.split_once(' ').unwrap_or((inner, ""));
        let mut el = El {
            name: name.to_owned(),
            ..El::default()
        };
        while !attrs.trim().is_empty() {
            let (key, value) = attrs.trim_start().split_once("=\"").expect("quoted");
            let (value, after) = value.split_once('"').expect("closed");
            assert!(!value.contains('<'), "a bare < in {key}");
            assert!(
                el.attrs.insert(key.to_owned(), unescape(value)).is_none(),
                "{key} twice"
            );
            attrs = after;
        }
        if empty {
            open.last_mut().unwrap().children.push(el);
        } else {
            open.push(el);
        }
    }
    assert_eq!(open.len(), 1, "all closed");
    let mut roots = open.pop().unwrap().children;
    assert_eq!(roots.len(), 1, "one root");
    roots.pop().unwrap()
}

/// The members of a written package, in order.
struct Package(Vec<(String, Vec<u8>)>);

impl Package {
    fn of(doc: &Doc) -> Package {
        let bytes = write(doc).unwrap();
        assert_eq!(bytes, write(doc).unwrap(), "the same bytes again");
        let members = zip::entries(&bytes)
            .unwrap()
            .iter()
            .map(|e| {
                let name = String::from_utf8(e.name.clone()).unwrap();
                (name, e.data(u64::MAX).unwrap())
            })
            .collect();
        let package = Package(members);
        package.check();
        package
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|m| m.0 == name)
    }

    fn part(&self, name: &str) -> El {
        let data = &self.0.iter().find(|m| m.0 == name).expect(name).1;
        parse(std::str::from_utf8(data).unwrap())
    }

    fn document(&self) -> El {
        self.part("word/document.xml")
    }

    /// The target of each relationship of `word/{part}`.
    fn rels(&self, part: &str) -> HashMap<String, String> {
        let name = format!("word/_rels/{part}.rels");
        if !self.has(&name) {
            return HashMap::new();
        }
        self.part(&name)
            .all("Relationship")
            .iter()
            .map(|r| (r.attr("Id").to_owned(), r.attr("Target").to_owned()))
            .collect()
    }

    /// What every package must be.
    fn check(&self) {
        assert_eq!(self.0[0].0, "[Content_Types].xml");
        let types = self.part("[Content_Types].xml");
        let defaults: HashSet<&str> = types
            .all("Default")
            .iter()
            .map(|d| d.attr("Extension"))
            .collect();
        let overrides: HashSet<&str> = types
            .all("Override")
            .iter()
            .map(|o| o.attr("PartName"))
            .collect();
        for name in &overrides {
            assert!(self.has(&name[1..]), "{name} is listed and missing");
        }
        let mut ids = HashSet::new();
        let mut marks = HashSet::new();
        for (name, _) in &self.0 {
            let (stem, extension) = name.rsplit_once('.').unwrap();
            assert!(defaults.contains(extension), "{name} has no type");
            if extension != "xml" && extension != "rels" {
                continue;
            }
            let root = self.part(name);
            check_order(&root);
            if extension == "rels" || stem.starts_with('[') {
                continue;
            }
            assert!(overrides.contains(format!("/{name}").as_str()), "{name}");
            let file = name.rsplit('/').next().unwrap();
            let rels = self.rels(file);
            fn references(el: &El, rels: &HashMap<String, String>) {
                for key in ["r:id", "r:embed"] {
                    if let Some(id) = el.attrs.get(key) {
                        assert!(rels.contains_key(id), "{id} is not there");
                    }
                }
                el.children.iter().for_each(|c| references(c, rels));
            }
            references(&root, &rels);
            for drawing in root.all("wp:docPr") {
                assert!(ids.insert(drawing.attr("id").to_owned()), "docPr id twice");
            }
            for mark in root.all("w:bookmarkStart") {
                assert!(marks.insert(mark.attr("w:id").to_owned()), "bookmark id");
            }
            // A cell ends with a paragraph; tables don't touch.
            for tag in ["w:body", "w:tc", "w:hdr", "w:ftr", "w:txbxContent"] {
                for el in root.all(tag) {
                    let kinds: Vec<&str> = el
                        .children
                        .iter()
                        .map(|c| c.name.as_str())
                        .filter(|&n| n != "w:sectPr" && n != "w:tcPr")
                        .collect();
                    assert_eq!(kinds.last(), Some(&"w:p"), "{name} {tag}");
                    assert!(!kinds.windows(2).any(|w| w == ["w:tbl", "w:tbl"]), "{name}");
                }
            }
        }
        // Everything a part refers to is there.
        for (name, _) in self.0.iter().filter(|m| m.0.starts_with("word/_rels/")) {
            let part = self.part(name);
            for r in part.all("Relationship") {
                if r.attr("TargetMode") != "External" {
                    assert!(self.has(&format!("word/{}", r.attr("Target"))), "{name}");
                }
            }
        }
    }
}

/// Fail when the children of an element aren't in its schema's order.
fn check_order(el: &El) {
    const ORDERS: [(&str, &str); 9] = [
        (
            "w:pPr",
            "pStyle keepNext keepLines pageBreakBefore framePr widowControl numPr \
             suppressLineNumbers pBdr shd tabs suppressAutoHyphens bidi spacing ind \
             contextualSpacing jc textDirection outlineLvl rPr sectPr",
        ),
        (
            "w:rPr",
            "rStyle rFonts b bCs i iCs caps smallCaps strike dstrike vanish color spacing w \
             kern position sz szCs highlight u effect bdr shd fitText vertAlign rtl cs lang",
        ),
        (
            "w:tcPr",
            "cnfStyle tcW gridSpan hMerge vMerge tcBorders shd noWrap tcMar textDirection \
             tcFitText vAlign hideMark",
        ),
        (
            "w:sectPr",
            "headerReference|footerReference footnotePr endnotePr type pgSz pgMar paperSrc \
             pgBorders lnNumType pgNumType cols formProt vAlign noEndnote titlePg \
             textDirection bidi rtlGutter docGrid",
        ),
        (
            "w:tblPr",
            "tblStyle tblpPr tblOverlap bidiVisual tblStyleRowBandSize tblStyleColBandSize \
             tblW jc tblCellSpacing tblInd tblBorders shd tblLayout tblCellMar tblLook",
        ),
        ("w:trPr", "cantSplit trHeight tblHeader"),
        (
            "w:lvl",
            "start numFmt lvlRestart pStyle isLgl suff lvlText lvlPicBulletId legacy lvlJc pPr rPr",
        ),
        (
            "w:style",
            "name aliases basedOn next link autoRedefine hidden uiPriority semiHidden \
             unhideWhenUsed qFormat locked rsid pPr rPr tblPr trPr tcPr tblStylePr",
        ),
        ("w:tcBorders", "top left bottom right insideH insideV"),
    ];
    if let Some((_, order)) = ORDERS.iter().find(|o| o.0 == el.name) {
        let place = |child: &El| {
            let name = child.name.trim_start_matches("w:");
            order
                .split_whitespace()
                .position(|w| w.split('|').any(|n| n == name))
                .unwrap_or_else(|| panic!("{name} is not of {}", el.name))
        };
        let places: Vec<usize> = el.children.iter().map(place).collect();
        assert!(
            places.windows(2).all(|w| w[0] <= w[1]),
            "{}: {:?}",
            el.name,
            el.children.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
    }
    el.children.iter().for_each(check_order);
}

fn style() -> RunStyle {
    RunStyle {
        size: 11.0,
        ..RunStyle::default()
    }
}

fn text(t: &str, style: RunStyle) -> Inline {
    Inline::Text {
        text: t.to_owned(),
        style,
        link: None,
    }
}

fn linked(t: &str, link: Link) -> Inline {
    Inline::Text {
        text: t.to_owned(),
        style: style(),
        link: Some(link),
    }
}

fn para(t: &str) -> Paragraph {
    Paragraph {
        content: vec![text(t, style())],
        ..Paragraph::default()
    }
}

fn block(t: &str) -> Block {
    Block::Paragraph(para(t))
}

fn section(blocks: Vec<Block>) -> Section {
    Section {
        new_page: true,
        width: 612.0,
        height: 792.0,
        margins: [72.0; 4],
        header_at: 36.0,
        footer_at: 36.0,
        blocks,
        ..Section::default()
    }
}

fn doc(sections: Vec<Section>) -> Doc {
    Doc {
        sections,
        fonts: vec![Font {
            name: "Arial".to_owned(),
            serif: false,
            mono: false,
        }],
        ..Doc::default()
    }
}

fn cell(column: usize, across: usize, down: usize, t: &str) -> Cell {
    Cell {
        column,
        column_span: across,
        row_span: down,
        blocks: vec![block(t)],
        ..Cell::default()
    }
}

fn table(columns: usize, rows: Vec<Vec<Cell>>) -> Block {
    Block::Table(Table {
        widths: vec![50.0; columns],
        rows: rows
            .into_iter()
            .map(|cells| Row {
                height: 16.0,
                cells,
                ..Row::default()
            })
            .collect(),
        ..Table::default()
    })
}

/// A PNG of one colour.
fn png(width: u32, height: u32, rgb: [u8; 3]) -> Picture {
    let samples = rgb.repeat((width * height) as usize);
    Picture {
        data: crate::render::encode::png(&samples, width, height, 2),
        jpeg: false,
    }
}

/// A document that uses every part of the model.
fn everything() -> Doc {
    let font = |name: &str, serif, mono| Font {
        name: name.to_owned(),
        serif,
        mono,
    };
    let bold = RunStyle {
        bold: true,
        size: 18.0,
        colour: 0x1F_4E79,
        ..style()
    };
    let serif = RunStyle { font: 1, ..style() };
    let heading = Paragraph {
        heading: Some(1),
        bookmarks: vec!["page_1".to_owned()],
        content: vec![text("A heading of the first level", bold)],
        rule_below: Some(Border {
            width: 1.0,
            colour: 0x80_8080,
        }),
        pitch: Some(22.0),
        ..Paragraph::default()
    };
    let mixed = Paragraph {
        align: Align::Justify,
        before: 6.0,
        pitch: Some(14.0),
        first_line: 18.0,
        content: vec![
            text("Plain, ", style()),
            text(
                "bold, ",
                RunStyle {
                    bold: true,
                    ..style()
                },
            ),
            text(
                "italic, ",
                RunStyle {
                    italic: true,
                    ..serif
                },
            ),
            text(
                "underlined, ",
                RunStyle {
                    underline: true,
                    ..style()
                },
            ),
            text(
                "struck, ",
                RunStyle {
                    strike: true,
                    ..style()
                },
            ),
            text(
                "shaded, ",
                RunStyle {
                    shade: Some(0xFF_FF00),
                    ..style()
                },
            ),
            text("x", style()),
            text(
                "2",
                RunStyle {
                    script: Script::Super,
                    ..style()
                },
            ),
            text(" H", style()),
            text(
                "2",
                RunStyle {
                    script: Script::Sub,
                    ..style()
                },
            ),
            text("O, ", style()),
            linked(
                "a web link",
                Link::Web("https://example.com/a b?q=1&r=<2>".to_owned()),
            ),
            text(" and ", style()),
            linked("a link back", Link::Bookmark("page_1".to_owned())),
            text(". The words go on so that the line wraps.", style()),
        ],
        ..Paragraph::default()
    };
    let hebrew = |align, t: &str| {
        Block::Paragraph(Paragraph {
            align,
            rtl: true,
            content: vec![text(
                t,
                RunStyle {
                    rtl: true,
                    ..style()
                },
            )],
            ..Paragraph::default()
        })
    };
    let item = |list, level, t: &str| {
        Block::Paragraph(Paragraph {
            list: Some((list, level)),
            indent: 36.0 * (f64::from(level) + 1.0),
            first_line: -18.0,
            content: vec![text(t, style())],
            ..Paragraph::default()
        })
    };
    let tabbed = Paragraph {
        tabs: vec![Tab {
            at: 400.0,
            kind: TabKind::End,
            dots: true,
        }],
        shade: Some(0xEE_EEEE),
        content: vec![
            text("Contents", style()),
            Inline::Tab,
            text("7", style()),
            Inline::LineBreak,
            text("after a break", style()),
        ],
        ..Paragraph::default()
    };
    let placed = |picture, width, height, float| {
        Inline::Picture(Placed {
            picture,
            width,
            height,
            float,
        })
    };
    let pictured = Paragraph {
        pitch: Some(12.0),
        content: vec![
            text("A picture in the line ", style()),
            placed(0, 30.0, 20.0, None),
            placed(
                0,
                90.0,
                60.0,
                Some(Float {
                    x: 450.0,
                    y: 330.0,
                    wrap: Wrap::Square,
                }),
            ),
            placed(
                1,
                612.0,
                40.0,
                Some(Float {
                    x: 0.0,
                    y: 740.0,
                    wrap: Wrap::Behind,
                }),
            ),
            Inline::Box(TextBox {
                x: 500.0,
                y: 150.0,
                width: 120.0,
                height: 18.0,
                turn: 90.0,
                wraps: true,
                paragraphs: vec![para("Turned a quarter")],
            }),
            text(
                " and more text that has to go around the square picture on the right side of \
                 the page, over several lines of the paragraph, so that the wrap shows.",
                style(),
            ),
        ],
        ..Paragraph::default()
    };
    let line = Some(Border {
        width: 0.5,
        colour: 0,
    });
    let boxed = |column, across, down, t: &str| Cell {
        borders: [line; 4],
        padding: [4.0, 2.0, 4.0, 0.0],
        ..cell(column, across, down, t)
    };
    let merged = Block::Table(Table {
        indent: 0.0,
        before: 8.0,
        widths: vec![100.0, 100.0, 100.0],
        rows: vec![
            Row {
                height: 18.0,
                header: true,
                cells: vec![Cell {
                    shade: Some(0xD9_E2F3),
                    valign: VAlign::Center,
                    ..boxed(0, 3, 1, "A head across three columns")
                }],
            },
            Row {
                height: 36.0,
                header: false,
                cells: vec![
                    Cell {
                        valign: VAlign::Bottom,
                        ..boxed(0, 1, 2, "Down two rows")
                    },
                    boxed(1, 1, 1, "b"),
                    boxed(2, 1, 1, "c"),
                ],
            },
            Row {
                height: 18.0,
                header: false,
                cells: vec![boxed(1, 2, 1, "Across two")],
            },
        ],
    });
    let mut first = section(vec![
        Block::Paragraph(heading),
        Block::Paragraph(mixed),
        hebrew(Align::Start, "שלום עולם, פסקה מימין לשמאל"),
        hebrew(Align::End, "בקצה השמאלי"),
        item(0, 0, "First numbered"),
        item(0, 1, "Under it"),
        item(0, 0, "Second numbered"),
        item(1, 0, "A round bullet"),
        item(2, 0, "A square bullet"),
        Block::Paragraph(tabbed),
        merged,
        table(2, vec![vec![cell(0, 1, 1, "a second table")]]),
        Block::Paragraph(pictured),
    ]);
    let numbered = |t: &str| {
        vec![Block::Paragraph(Paragraph {
            align: Align::Center,
            content: vec![text(t, style()), Inline::PageNumber(style())],
            ..Paragraph::default()
        })]
    };
    first.header = Furniture {
        usual: numbered("Odd page "),
        even: Some(numbered("Even page ")),
    };
    first.footer = Furniture {
        usual: vec![Block::Paragraph(Paragraph {
            content: vec![placed(0, 12.0, 8.0, None), text(" the footer", style())],
            ..Paragraph::default()
        })],
        even: None,
    };
    first.numbering = Some(PageNumbers {
        start: 3,
        format: NumberFormat::LowerRoman,
    });
    let long = "Words in a column that run on for a while, so that both columns have text. ";
    let mut columns = section(vec![
        block(&long.repeat(8)),
        Block::Paragraph(Paragraph {
            content: vec![Inline::ColumnBreak, text(&long.repeat(5), style())],
            ..Paragraph::default()
        }),
    ]);
    columns.new_page = true;
    columns.columns = vec![
        Column {
            width: 220.0,
            gap: 28.0,
        },
        Column {
            width: 220.0,
            gap: 0.0,
        },
    ];
    let mut wide = section(vec![table(
        2,
        vec![vec![cell(0, 2, 1, "A landscape page")]],
    )]);
    (wide.width, wide.height) = (792.0, 612.0);
    let levels = |marker: Marker| List {
        levels: vec![ListLevel {
            marker,
            indent: 36.0,
            hanging: 18.0,
        }],
    };
    let number = |format, before: &str, after: &str| Marker::Number {
        format,
        start: 1,
        before: before.to_owned(),
        after: after.to_owned(),
    };
    Doc {
        sections: vec![first, columns, wide],
        fonts: vec![
            font("Arial", false, false),
            font("Times New Roman", true, false),
        ],
        pictures: vec![png(30, 20, [200, 40, 40]), png(10, 2, [40, 90, 200])],
        lists: vec![
            List {
                levels: vec![
                    ListLevel {
                        marker: number(NumberFormat::Decimal, "", "."),
                        indent: 36.0,
                        hanging: 18.0,
                    },
                    ListLevel {
                        marker: number(NumberFormat::LowerLetter, "(", ")"),
                        indent: 72.0,
                        hanging: 18.0,
                    },
                ],
            },
            levels(Marker::Bullet('\u{F0B7}')),
            levels(Marker::Bullet('\u{F0A7}')),
        ],
        meta: Meta {
            title: "Every <feature> & \"more\"".to_owned(),
            author: "Someone".to_owned(),
            subject: String::new(),
            keywords: "a, b".to_owned(),
            created: Some("2024-05-01T10:20:30Z".to_owned()),
            modified: Some("yesterday".to_owned()),
        },
    }
}

#[test]
fn a_package_holds_its_parts_with_their_types() {
    let package = Package::of(&everything());
    for name in [
        "_rels/.rels",
        "docProps/core.xml",
        "docProps/app.xml",
        "word/document.xml",
        "word/styles.xml",
        "word/settings.xml",
        "word/fontTable.xml",
        "word/numbering.xml",
        "word/header1.xml",
        "word/footer1.xml",
        "word/_rels/document.xml.rels",
        "word/_rels/footer1.xml.rels",
        "word/media/image1.png",
        "word/media/image2.png",
    ] {
        assert!(package.has(name), "{name}");
    }
    assert!(!package.has("word/_rels/header1.xml.rels"));
    let core = package.part("docProps/core.xml");
    assert_eq!(core.all("dc:title")[0].text, "Every <feature> & \"more\"");
    assert_eq!(core.all("dcterms:created").len(), 1);
    assert!(core.all("dcterms:modified").is_empty());
    assert!(core.all("dc:subject").is_empty());
    assert_eq!(
        package.part("docProps/app.xml").all("Application")[0].text,
        "Quire"
    );
    let document = package.document();
    assert_eq!(document.all("w:drawing").len(), 4);
    assert_eq!(document.all("wp:anchor").len(), 3);
    assert_eq!(document.all("wp:inline").len(), 1);
    assert_eq!(document.all("wps:bodyPr")[0].attr("vert"), "vert");
    assert_eq!(document.all("w:fldChar").len(), 0);
    let fields = package.part("word/header1.xml");
    assert_eq!(fields.all("w:instrText")[0].text, " PAGE ");
    assert_eq!(package.part("word/styles.xml").all("w:style").len(), 12);
    let numbering = package.part("word/numbering.xml");
    let texts: Vec<&str> = numbering
        .all("w:lvlText")
        .iter()
        .map(|t| t.attr("w:val"))
        .collect();
    assert_eq!(texts, ["%1.", "(%2)", "•", "▪"]);
    let sizes = document.all("w:pgSz");
    assert_eq!(sizes[2].attr("w:orient"), "landscape");
    assert_eq!(document.all("w:col").len(), 2);
    let number = document.all("w:pgNumType")[0];
    assert_eq!(
        (number.attr("w:fmt"), number.attr("w:start")),
        ("lowerRoman", "3")
    );
}

#[test]
fn an_empty_document_has_one_paragraph() {
    let package = Package::of(&Doc::default());
    let body = package.document();
    let body = body.child("w:body").unwrap();
    let names: Vec<&str> = body.children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["w:p", "w:sectPr"]);
    assert!(!package.has("word/numbering.xml"));
    assert!(!package.has("word/header1.xml"));
    assert_eq!(body.all("w:pgSz")[0].attr("w:w"), "12240");
}

#[test]
fn hostile_text_makes_well_formed_parts() {
    let nasty = "a\u{0}\u{1}\u{b}\u{1f}<b>]]>&amp;\"'\u{FFFE}\u{FFFF}\u{1F600}\tz\r\nend";
    let mut d = doc(vec![section(vec![block(nasty)])]);
    d.fonts[0].name = "F\"<\u{0}>&".to_owned();
    d.meta.title = nasty.repeat(40);
    d.lists = vec![List {
        levels: vec![ListLevel {
            marker: Marker::Number {
                format: NumberFormat::UpperRoman,
                start: u32::MAX,
                before: "<%".to_owned(),
                after: "\"\u{2}".to_owned(),
            },
            indent: f64::NAN,
            hanging: f64::INFINITY,
        }],
    }];
    let package = Package::of(&d);
    let body = package.document();
    assert_eq!(body.words(), "a<b>]]>&amp;\"'\u{1F600}zend");
    assert_eq!((body.all("w:tab").len(), body.all("w:br").len()), (1, 1));
    assert_eq!(
        package.part("word/fontTable.xml").all("w:font")[0].attr("w:name"),
        "F\"<>&"
    );
    let title = package.part("docProps/core.xml");
    assert_eq!(title.all("dc:title")[0].text.chars().count(), 255);
    assert_eq!(
        package.part("word/numbering.xml").all("w:lvlText")[0].attr("w:val"),
        "<%1\""
    );
}

#[test]
fn numbers_stay_in_what_word_takes() {
    assert_eq!(xml::twips(f64::NAN), 0);
    assert_eq!(xml::twips(f64::NEG_INFINITY), 0);
    assert_eq!(xml::twips(-1e300), -31_680);
    assert_eq!((xml::side(0.0), xml::side(1e9)), (144, 31_680));
    assert_eq!((xml::half_points(0.0), xml::half_points(1e9)), (2, 3276));
    assert_eq!((xml::eighths(0.0), xml::eighths(100.0)), (2, 96));
    assert_eq!(xml::angle(-90.0), 16_200_000);
    assert_eq!(xml::angle(360.0), 0);
    assert_eq!(xml::emu(1.0), 12_700);
    let mut s = section(vec![block("x")]);
    (s.width, s.height, s.margins) = (f64::NAN, 1e9, [1e9, -5.0, 1e9, 3.0]);
    let body = Package::of(&doc(vec![s])).document();
    let size = body.all("w:pgSz")[0];
    assert_eq!((size.attr("w:w"), size.attr("w:h")), ("144", "31680"));
    let margins = body.all("w:pgMar")[0];
    assert_eq!(
        (margins.attr("w:left"), margins.attr("w:right")),
        ("0", "0")
    );
}

#[test]
fn runs_that_look_alike_are_one() {
    let big = RunStyle {
        size: 20.0,
        bold: true,
        ..style()
    };
    let d = doc(vec![section(vec![Block::Paragraph(Paragraph {
        content: vec![
            text("one ", style()),
            text("two ", style()),
            text("three", big),
            linked("four", Link::Web("http://a.example".to_owned())),
            linked(" five", Link::Web("http://a.example".to_owned())),
        ],
        ..Paragraph::default()
    })])]);
    let body = Package::of(&d).document();
    let runs: Vec<String> = body.all("w:r").iter().map(|r| r.words()).collect();
    assert_eq!(runs, ["one two ", "three", "four five"]);
    assert_eq!(body.all("w:hyperlink").len(), 1);
    // The usual look is the style's, and a run says only what differs.
    let properties = body.all("w:r")[0].child("w:rPr");
    assert!(properties.is_none(), "{properties:?}");
    assert_eq!(body.all("w:r")[1].all("w:sz")[0].attr("w:val"), "40");
}

#[test]
fn headings_take_their_style_from_the_first() {
    let big = RunStyle {
        size: 20.0,
        bold: true,
        colour: 0x33_6699,
        ..style()
    };
    let heading = |content| {
        Block::Paragraph(Paragraph {
            heading: Some(2),
            content,
            ..Paragraph::default()
        })
    };
    let light = RunStyle { bold: false, ..big };
    let d = doc(vec![section(vec![
        heading(vec![text("First", big)]),
        heading(vec![text("Second", light)]),
        block("a body of text, longer than the headings are"),
    ])]);
    let package = Package::of(&d);
    let styles = package.part("word/styles.xml");
    let two = styles
        .all("w:style")
        .into_iter()
        .find(|s| s.attr("w:styleId") == "Heading2")
        .unwrap();
    assert_eq!(two.all("w:sz")[0].attr("w:val"), "40");
    assert_eq!(two.all("w:color")[0].attr("w:val"), "336699");
    assert_eq!(two.all("w:outlineLvl")[0].attr("w:val"), "1");
    assert_eq!(two.all("w:b").len(), 1);
    let default = styles.all("w:rPrDefault")[0];
    assert_eq!(default.all("w:sz")[0].attr("w:val"), "22");
    let body = package.document();
    let paragraphs = body.all("w:p");
    assert_eq!(paragraphs[0].all("w:pStyle")[0].attr("w:val"), "Heading2");
    assert!(paragraphs[0].all("w:rPr").is_empty());
    assert_eq!(paragraphs[1].all("w:b")[0].attr("w:val"), "0");
}

/// The grid of a table as text: a cell's words with its span, `^` below a
/// merged cell, `.` for an empty one.
fn grid(tbl: &El) -> Vec<Vec<String>> {
    tbl.children
        .iter()
        .filter(|c| c.name == "w:tr")
        .map(|row| {
            row.children
                .iter()
                .filter(|c| c.name == "w:tc")
                .map(|tc| {
                    let span = tc
                        .all("w:gridSpan")
                        .first()
                        .map_or("1", |s| s.attr("w:val"));
                    let merge = tc.all("w:vMerge").first().map(|m| m.attr("w:val"));
                    let words = match (merge, tc.words()) {
                        (Some(""), _) => "^".to_owned(),
                        (_, w) if w.is_empty() => ".".to_owned(),
                        (_, w) => w,
                    };
                    format!("{words}:{span}")
                })
                .collect()
        })
        .collect()
}

#[test]
fn spans_merge_and_the_first_cell_keeps_its_place() {
    // The nine rows of "c" stop at the last, and "outside", past the grid,
    // joins it.
    let d = doc(vec![section(vec![table(
        3,
        vec![
            vec![
                cell(0, 2, 2, "a"),
                cell(2, 1, 1, "b"),
                cell(1, 1, 1, "over"),
            ],
            vec![cell(1, 1, 1, "late"), cell(2, 9, 9, "c")],
            vec![cell(7, 1, 1, "outside")],
            vec![],
        ],
    )])]);
    let body = Package::of(&d).document();
    let tbl = body.all("w:tbl")[0];
    assert_eq!(
        grid(tbl),
        [
            vec!["aoverlate:2", "b:1"],
            vec!["^:2", "coutside:1"],
            vec![".:1", ".:1", "^:1"],
            vec![".:1", ".:1", "^:1"],
        ]
    );
}

#[test]
fn columns_past_words_limit_join_the_last() {
    let cells = (0..70).map(|i| cell(i, 1, 1, &format!("c{i} "))).collect();
    let d = doc(vec![section(vec![table(70, vec![cells])])]);
    let body = Package::of(&d).document();
    let tbl = body.all("w:tbl")[0];
    let columns = tbl.all("w:gridCol");
    assert_eq!(columns.len(), 63);
    assert_eq!(columns[62].attr("w:w"), "8000");
    let row = &grid(tbl)[0];
    assert_eq!(row.len(), 63);
    assert!(row[62].starts_with("c62 c63 ") && row[62].ends_with("c69 :1"));
}

#[test]
fn tables_are_kept_apart_and_end_with_a_paragraph() {
    let one = || table(1, vec![vec![cell(0, 1, 1, "t")]]);
    let nested = Block::Table(Table {
        widths: vec![100.0],
        rows: vec![Row {
            cells: vec![Cell {
                blocks: vec![one(), one()],
                ..Cell::default()
            }],
            ..Row::default()
        }],
        ..Table::default()
    });
    let mut first = section(vec![one(), one(), nested]);
    first.header.usual = vec![one()];
    let last = section(vec![one(), Block::Table(Table::default())]);
    // `check` asserts that cells, headers and the body end in a paragraph.
    let body = Package::of(&doc(vec![first, section(Vec::new()), last])).document();
    assert_eq!(body.all("w:sectPr").len(), 3);
    let body = body.child("w:body").unwrap();
    let names: Vec<&str> = body.children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "w:tbl", "w:p", "w:tbl", "w:p", "w:tbl", "w:p", "w:p", "w:tbl", "w:p", "w:sectPr"
        ]
    );
}

#[test]
fn sections_without_headers_name_empty_ones() {
    let mut with = section(vec![block("b")]);
    with.header = Furniture {
        usual: vec![block("usual")],
        even: Some(vec![block("even")]),
    };
    let mut same = section(vec![block("c")]);
    same.header.usual = vec![block("usual")];
    let d = doc(vec![
        section(vec![block("a")]),
        with,
        section(vec![block("d")]),
        same,
    ]);
    let package = Package::of(&d);
    let body = package.document();
    let rels = package.rels("document.xml");
    let named: Vec<Vec<(String, String)>> = body
        .all("w:sectPr")
        .iter()
        .map(|s| {
            s.all("w:headerReference")
                .iter()
                .map(|h| {
                    let part = package.part(&format!("word/{}", rels[h.attr("r:id")]));
                    (h.attr("w:type").to_owned(), part.words())
                })
                .collect()
        })
        .collect();
    let pair = |a: &str, b: &str| {
        vec![
            ("default".to_owned(), a.to_owned()),
            ("even".to_owned(), b.to_owned()),
        ]
    };
    assert_eq!(
        named,
        [
            Vec::new(),
            pair("usual", "even"),
            pair("", ""),
            pair("usual", "usual"),
        ]
    );
    // Parts that are the same are one.
    assert_eq!(
        package
            .0
            .iter()
            .filter(|m| m.0.starts_with("word/header"))
            .count(),
        3
    );
    assert!(body.all("w:footerReference").is_empty());
    let settings = package.part("word/settings.xml");
    assert_eq!(settings.all("w:evenAndOddHeaders").len(), 1);
}

#[test]
fn bookmarks_and_links() {
    let marked = |names: &[&str], content| {
        Block::Paragraph(Paragraph {
            bookmarks: names.iter().map(|&n| n.to_owned()).collect(),
            content,
            ..Paragraph::default()
        })
    };
    let web = |uri: &str, t: &str| linked(t, Link::Web(uri.to_owned()));
    let d = doc(vec![section(vec![
        marked(&["here", "not a name", "1st"], vec![text("a", style())]),
        marked(&["here", "there_2"], Vec::new()),
        marked(
            &[],
            vec![
                web("javascript:alert(1)", "js "),
                web("file:///etc/passwd", "file "),
                web("http://[bad", "broken "),
                web("https://", "empty "),
                web("http://a b@c.example/", "spaced "),
                web("http://a@b@c.example/", "twice "),
                web("http://a..example/", "dots "),
                web("HTTPS://ü.example/é path#a#b%zz%41", "good "),
                web("mailto:a@b.example", "mail "),
                linked("inner ", Link::Bookmark("there_2".to_owned())),
                linked("bad", Link::Bookmark("a b".to_owned())),
            ],
        ),
    ])]);
    let package = Package::of(&d);
    let body = package.document();
    let names: Vec<&str> = body
        .all("w:bookmarkStart")
        .iter()
        .map(|b| b.attr("w:name"))
        .collect();
    assert_eq!(names, ["here", "there_2"]);
    let links = body.all("w:hyperlink");
    let words: Vec<String> = links.iter().map(|l| l.words()).collect();
    assert_eq!(words, ["good ", "mail ", "inner "]);
    assert_eq!(links[2].attr("w:anchor"), "there_2");
    let rels = package.rels("document.xml");
    assert_eq!(
        rels[links[0].attr("r:id")],
        "HTTPS://ü.example/%C3%A9%20path#a%23b%25zz%41"
    );
    assert!(
        body.words()
            .starts_with("ajs file broken empty spaced twice dots good ")
    );
    assert!(body.words().ends_with("bad"));
}

#[test]
fn right_to_left_keeps_the_start_and_end_edges() {
    let rtl = |align| {
        Block::Paragraph(Paragraph {
            align,
            rtl: true,
            indent: 10.0,
            content: vec![text(
                "שלום",
                RunStyle {
                    rtl: true,
                    bold: true,
                    ..style()
                },
            )],
            ..Paragraph::default()
        })
    };
    let d = doc(vec![section(vec![rtl(Align::Start), rtl(Align::End)])]);
    let body = Package::of(&d).document();
    let paragraphs = body.all("w:p");
    for p in &paragraphs {
        assert_eq!(p.all("w:bidi").len(), 1);
        assert_eq!(p.all("w:rtl").len(), 1);
        assert_eq!(p.all("w:bCs").len(), 1);
        assert_eq!(p.all("w:ind")[0].attr("w:left"), "200");
    }
    assert!(paragraphs[0].all("w:jc").is_empty());
    assert_eq!(paragraphs[1].all("w:jc")[0].attr("w:val"), "right");
}

#[test]
fn list_items_say_only_where_they_differ() {
    let item = |indent, first_line| {
        Block::Paragraph(Paragraph {
            list: Some((0, 5)),
            indent,
            first_line,
            content: vec![text("item", style())],
            pitch: Some(12.0),
            ..Paragraph::default()
        })
    };
    let mut d = doc(vec![section(vec![item(36.0, -18.0), item(50.0, -18.0)])]);
    d.lists = vec![List {
        levels: vec![ListLevel {
            marker: Marker::Bullet('-'),
            indent: 36.0,
            hanging: 18.0,
        }],
    }];
    let body = Package::of(&d).document();
    let paragraphs = body.all("w:p");
    assert_eq!(paragraphs[0].all("w:ilvl")[0].attr("w:val"), "0");
    assert_eq!(paragraphs[0].all("w:numId")[0].attr("w:val"), "1");
    assert!(paragraphs[0].all("w:ind").is_empty());
    let indent = paragraphs[1].all("w:ind")[0];
    assert_eq!(indent.attr("w:left"), "1000");
    assert_eq!(indent.attrs.len(), 1);
}

#[test]
fn indexes_out_of_range_are_skipped() {
    let shown = |picture, float| {
        Inline::Picture(Placed {
            picture,
            width: 10.0,
            height: 10.0,
            float,
        })
    };
    let mut d = doc(vec![section(vec![Block::Paragraph(Paragraph {
        list: Some((9, 9)),
        heading: Some(9),
        pitch: Some(12.0),
        content: vec![
            shown(5, None),
            shown(usize::MAX, None),
            shown(0, None),
            text(
                "x",
                RunStyle {
                    font: 77,
                    ..style()
                },
            ),
        ],
        ..Paragraph::default()
    })])]);
    // A picture whose file never came.
    d.pictures = vec![Picture {
        data: Vec::new(),
        jpeg: false,
    }];
    d.lists = vec![List::default()];
    d.sections[0].blocks.push(table(
        0,
        vec![vec![cell(usize::MAX, usize::MAX, usize::MAX, "far")]],
    ));
    let package = Package::of(&d);
    let body = package.document();
    assert!(body.all("w:drawing").is_empty());
    assert!(body.all("w:numPr").is_empty());
    assert!(body.all("w:pStyle").is_empty());
    assert!(body.all("w:rFonts").is_empty());
    assert_eq!(body.all("w:spacing")[0].attr("w:line"), "240");
    assert!(body.words().contains("far"));
    assert!(!package.has("word/numbering.xml"));
    d.fonts.clear();
    Package::of(&d);
}

#[test]
fn a_line_with_a_picture_has_no_exact_height() {
    let mut d = doc(vec![section(vec![Block::Paragraph(Paragraph {
        pitch: Some(12.0),
        content: vec![Inline::Picture(Placed {
            picture: 0,
            width: 50.0,
            height: 50.0,
            float: None,
        })],
        ..Paragraph::default()
    })])]);
    d.pictures = vec![Picture {
        data: vec![0xFF, 0xD8, 0xFF, 0xD9],
        jpeg: true,
    }];
    let package = Package::of(&d);
    assert!(package.document().all("w:spacing").is_empty());
    assert!(package.has("word/media/image1.jpg"));
}

#[test]
fn a_quarter_turn_stands_the_box_up_and_other_turns_rotate_it() {
    let boxed = |turn| {
        Inline::Box(TextBox {
            x: 100.0,
            y: 200.0,
            width: 80.0,
            height: 20.0,
            turn,
            wraps: false,
            paragraphs: Vec::new(),
        })
    };
    let d = doc(vec![section(vec![Block::Paragraph(Paragraph {
        content: vec![boxed(270.0), boxed(-30.0)],
        ..Paragraph::default()
    })])]);
    let body = Package::of(&d).document();
    // A box of single lines must not wrap or clip in a wider font.
    let bodies = body.all("wps:bodyPr");
    assert!(
        bodies
            .iter()
            .all(|b| b.attr("wrap") == "none" && b.attr("vertOverflow") == "overflow")
    );
    let (turns, sizes) = (body.all("a:xfrm"), body.all("wp:extent"));
    assert_eq!(body.all("wps:bodyPr")[0].attr("vert"), "vert270");
    assert_eq!(
        (turns[0].attr("rot"), turns[1].attr("rot")),
        ("0", "19800000")
    );
    assert_eq!(
        (sizes[0].attr("cx"), sizes[0].attr("cy")),
        ("254000", "1016000")
    );
    // Its left edge moved in by half of what the width lost.
    assert_eq!(body.all("wp:posOffset")[0].text, "1651000");
    assert_eq!(body.all("wps:bodyPr")[1].attr("vert"), "horz");
    assert_ne!(body.all("wp:effectExtent")[1].attr("t"), "0");
    // An empty box still has a paragraph.
    assert_eq!(body.all("w:txbxContent")[0].children.len(), 1);
}
