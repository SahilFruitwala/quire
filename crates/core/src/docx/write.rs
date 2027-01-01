//! A [`super::model::Doc`] as a WordprocessingML package (ECMA-376 Part 1,
//! transitional): the parts, their relationships and content types, in a ZIP.
//! The same document gives the same bytes. Every element follows the order
//! its schema type lists, since Word refuses a file that doesn't.

mod body;
mod section;
mod shapes;
mod styles;
mod table;
#[cfg(test)]
mod tests;
mod xml;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use super::model::Doc;
use crate::error::Result;
use crate::zipout::Zip;

/// The start of relationship types and of content types.
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";
const MIME: &str = "application/vnd.openxmlformats-officedocument.";

/// The relationships of one part; ids count from `rId1` in the order added.
#[derive(Default)]
struct Rels {
    list: Vec<(&'static str, String, bool)>,
    ids: HashMap<(&'static str, String), usize>,
}

impl Rels {
    /// The id number of a relationship, the same for the same target.
    fn add(&mut self, kind: &'static str, target: String, external: bool) -> usize {
        if let Some(&id) = self.ids.get(&(kind, target.clone())) {
            return id;
        }
        self.list.push((kind, target.clone(), external));
        let id = self.list.len();
        self.ids.insert((kind, target), id);
        id
    }

    fn xml(&self) -> String {
        let mut out = String::from(xml::DECLARATION);
        out.push_str(
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        );
        for (i, (kind, target, external)) in self.list.iter().enumerate() {
            let mode = if *external {
                " TargetMode=\"External\""
            } else {
                ""
            };
            let _ = write!(
                out,
                "<Relationship Id=\"rId{}\" Type=\"{REL}{kind}\" Target=\"{}\"{mode}/>",
                i.saturating_add(1),
                xml::attr(target)
            );
        }
        out.push_str("</Relationships>");
        out
    }
}

/// A header or footer part.
struct Part {
    name: String,
    /// `"header"` or `"footer"`.
    kind: &'static str,
    xml: String,
    rels: Rels,
}

/// What writing the parts shares.
struct Writer<'a> {
    doc: &'a Doc,
    looks: styles::Looks,
    /// The relationships of the part being written.
    rels: Rels,
    /// The pictures shown, which become the media files.
    media: BTreeSet<usize>,
    /// Ids handed out to drawings and to bookmarks.
    drawings: u32,
    bookmarks: u32,
    names: HashSet<&'a str>,
}

/// The bytes of the `.docx` file.
pub(super) fn write(doc: &Doc) -> Result<Vec<u8>> {
    let mut writer = Writer {
        doc,
        looks: styles::Looks::of(doc),
        rels: Rels::default(),
        media: BTreeSet::new(),
        drawings: 0,
        bookmarks: 0,
        names: HashSet::new(),
    };
    let numbered = doc.lists.iter().any(|l| !l.levels.is_empty());
    for kind in ["styles", "settings", "fontTable"] {
        writer.rels.add(kind, format!("{kind}.xml"), false);
    }
    if numbered {
        writer
            .rels
            .add("numbering", "numbering.xml".to_owned(), false);
    }
    let body = writer.body();

    let mut xml_parts = vec![
        ("docProps/core.xml".to_owned(), styles::core(&doc.meta)),
        ("docProps/app.xml".to_owned(), styles::app()),
        ("word/document.xml".to_owned(), body.document),
        ("word/styles.xml".to_owned(), styles::styles(&writer.looks)),
        (
            "word/settings.xml".to_owned(),
            styles::settings(body.even_pages),
        ),
        ("word/fontTable.xml".to_owned(), styles::fonts(doc)),
    ];
    if numbered {
        xml_parts.push(("word/numbering.xml".to_owned(), styles::numbering(doc)));
    }
    let types = content_types(numbered, &body.parts, &writer);
    for part in body.parts {
        if !part.rels.list.is_empty() {
            xml_parts.push((format!("word/_rels/{}.rels", part.name), part.rels.xml()));
        }
        xml_parts.push((format!("word/{}", part.name), part.xml));
    }
    xml_parts.push(("word/_rels/document.xml.rels".to_owned(), writer.rels.xml()));

    let mut zip = Zip::default();
    zip.add_deflated("[Content_Types].xml", types.as_bytes())?;
    zip.add_deflated("_rels/.rels", package_rels().as_bytes())?;
    for (name, part) in &xml_parts {
        zip.add_deflated(name, part.as_bytes())?;
    }
    for &i in &writer.media {
        if let Some(picture) = doc.pictures.get(i) {
            // Image files are compressed already.
            let name = format!("word/{}", shapes::media_name(i, picture.jpeg));
            zip.add(&name, &picture.data)?;
        }
    }
    Ok(zip.finish())
}

fn package_rels() -> String {
    format!(
        "{}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
         <Relationship Id=\"rId1\" Type=\"{REL}officeDocument\" Target=\"word/document.xml\"/>\
         <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>\
         <Relationship Id=\"rId3\" Type=\"{REL}extended-properties\" Target=\"docProps/app.xml\"/>\
         </Relationships>",
        xml::DECLARATION
    )
}

fn content_types(numbered: bool, parts: &[Part], writer: &Writer) -> String {
    let mut out = String::from(xml::DECLARATION);
    out.push_str("<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">");
    out.push_str(
        "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    );
    let jpeg = |i: &usize| writer.doc.pictures.get(*i).is_some_and(|p| p.jpeg);
    for (extension, used) in [
        ("png", writer.media.iter().any(|i| !jpeg(i))),
        ("jpg", writer.media.iter().any(jpeg)),
    ] {
        if used {
            let kind = if extension == "png" { "png" } else { "jpeg" };
            let _ = write!(
                out,
                "<Default Extension=\"{extension}\" ContentType=\"image/{kind}\"/>"
            );
        }
    }
    let mut over = |name: &str, kind: &str| {
        let _ = write!(
            out,
            "<Override PartName=\"/{name}\" ContentType=\"{kind}+xml\"/>"
        );
    };
    let word = |kind: &str| format!("{MIME}wordprocessingml.{kind}");
    over("word/document.xml", &word("document.main"));
    over("word/styles.xml", &word("styles"));
    over("word/settings.xml", &word("settings"));
    over("word/fontTable.xml", &word("fontTable"));
    if numbered {
        over("word/numbering.xml", &word("numbering"));
    }
    for part in parts {
        over(&format!("word/{}", part.name), &word(part.kind));
    }
    over(
        "docProps/core.xml",
        "application/vnd.openxmlformats-package.core-properties",
    );
    over("docProps/app.xml", &format!("{MIME}extended-properties"));
    out.push_str("</Types>");
    out
}
