//! Attachments (#132, D103): embedded files in the `/Names /EmbeddedFiles`
//! name tree, file attachment annotations, and the catalog's associated
//! files (`/AF`, PDF 2.0 and PDF/A-3). List, extract, add and remove.

use std::collections::BTreeMap;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{decode_text, text_string};
use crate::metadata::{iso_to_pdf_date, pdf_date_to_iso};
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};

/// Where an attachment is referenced from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttachmentSource {
    /// An `/EmbeddedFiles` name tree entry, by its key's bytes.
    Embedded(Vec<u8>),
    /// A file attachment annotation (`id`) on `page` (0-based).
    Annotation { page: usize, id: ObjId },
    /// A file specification in the catalog's `/AF` that the name tree
    /// doesn't list.
    Associated(ObjId),
}

/// An attached file's description.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Attachment {
    pub source: AttachmentSource,
    /// The name tree key, or the file name for other sources.
    pub name: String,
    /// `/UF`, else `/F`, of the file specification.
    pub file_name: String,
    pub description: Option<String>,
    /// The embedded stream's `/Subtype` ("application/pdf").
    pub mime: Option<String>,
    /// `/Params /Size`: the file's length as the file states it.
    pub size: Option<u64>,
    /// `/Params /CreationDate` and `/ModDate` as ISO 8601.
    pub created: Option<String>,
    pub modified: Option<String>,
    /// `/AFRelationship` ("Source", "Data", "Alternative", …).
    pub relationship: Option<String>,
    /// Whether the file's bytes are embedded (`/EF`); a reference to an
    /// outside file has none.
    pub embedded: bool,
}

/// Options for [`Document::add_attachment`].
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct AttachOptions {
    pub description: Option<String>,
    /// MIME type, written as the stream's `/Subtype`.
    pub mime: Option<String>,
    /// Modification date, ISO 8601.
    pub modified: Option<String>,
    /// `/AFRelationship`; when set, the file is also listed in the
    /// catalog's `/AF`, as PDF/A-3 asks.
    pub relationship: Option<String>,
}

fn invalid(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.to_owned())
}

fn name_obj(s: &str) -> Object {
    Object::Name(Name::from(s))
}

impl Document {
    /// The `/Names /EmbeddedFiles` entries in key order.
    fn embedded_entries(&self) -> Vec<(Vec<u8>, Object)> {
        let Some(root) = self
            .catalog()
            .ok()
            .and_then(|c| self.get_key(c, b"Names").ok())
            .and_then(Object::as_dict)
            .and_then(|n| n.get(b"EmbeddedFiles"))
            .cloned()
        else {
            return Vec::new();
        };
        crate::merge::nav::name_tree(self, &root)
    }

    /// The catalog's `/AF` array.
    fn catalog_af(&self) -> Vec<Object> {
        match self.catalog().ok().map(|c| self.get_key(c, b"AF")) {
            Some(Ok(Object::Array(a))) => a.clone(),
            _ => Vec::new(),
        }
    }

    /// The embedded stream of a file specification: `/EF /UF`, else
    /// `/EF /F`.
    fn ef_stream<'a>(&'a self, fs: &'a Dict) -> Option<&'a Stream> {
        let ef = self.get_key(fs, b"EF").ok().and_then(Object::as_dict)?;
        [&b"UF"[..], b"F"]
            .iter()
            .find_map(|k| match self.get_key(ef, k) {
                Ok(Object::Stream(s)) => Some(s.as_ref()),
                _ => None,
            })
    }

    #[inline(never)]
    fn describe(
        &self,
        source: AttachmentSource,
        name: Option<String>,
        fs: &Object,
    ) -> Option<Attachment> {
        let fs = match self.resolve(fs).ok()? {
            Object::Dict(d) => d,
            // A bare string is a file name with nothing embedded.
            Object::String(s) => {
                let f = decode_text(&s.bytes);
                return Some(Attachment {
                    source,
                    name: name.unwrap_or_else(|| f.clone()),
                    file_name: f,
                    description: None,
                    mime: None,
                    size: None,
                    created: None,
                    modified: None,
                    relationship: None,
                    embedded: false,
                });
            }
            _ => return None,
        };
        let text = |d: &Dict, k: &[u8]| match self.get_key(d, k) {
            Ok(Object::String(s)) => Some(decode_text(&s.bytes)),
            _ => None,
        };
        let file_name = text(fs, b"UF")
            .or_else(|| text(fs, b"F"))
            .unwrap_or_default();
        let stream = self.ef_stream(fs);
        let params = stream.and_then(|s| self.get_key(&s.dict, b"Params").ok()?.as_dict());
        let date = |k: &[u8]| {
            params
                .and_then(|p| text(p, k))
                .and_then(|d| pdf_date_to_iso(&d))
        };
        Some(Attachment {
            source,
            name: name.unwrap_or_else(|| file_name.clone()),
            description: text(fs, b"Desc"),
            mime: stream
                .and_then(|s| self.get_key(&s.dict, b"Subtype").ok()?.as_name())
                .filter(|n| !n.is_empty())
                .map(|n| String::from_utf8_lossy(n).into_owned()),
            size: params
                .and_then(|p| self.get_key(p, b"Size").ok()?.as_integer())
                .and_then(|n| u64::try_from(n).ok()),
            created: date(b"CreationDate"),
            modified: date(b"ModDate"),
            relationship: self
                .get_key(fs, b"AFRelationship")
                .ok()
                .and_then(Object::as_name)
                .map(|n| String::from_utf8_lossy(n).into_owned()),
            embedded: stream.is_some(),
            file_name,
        })
    }

    /// Every attachment: name tree entries in key order, then the
    /// catalog's associated files the tree doesn't list, then file
    /// attachment annotations in page order.
    pub fn attachments(&self) -> Result<Vec<Attachment>> {
        let mut out = Vec::new();
        let entries = self.embedded_entries();
        for (key, v) in &entries {
            let name = Some(decode_text(key));
            if let Some(a) = self.describe(AttachmentSource::Embedded(key.clone()), name, v) {
                out.push(a);
            }
        }
        for af in self.catalog_af() {
            let Object::Ref(id) = af else { continue };
            if entries.iter().any(|(_, v)| *v == af) {
                continue;
            }
            if let Some(a) = self.describe(AttachmentSource::Associated(id), None, &af) {
                out.push(a);
            }
        }
        let tree = self.page_tree()?;
        for (page, pg) in tree.pages.iter().enumerate() {
            let Ok(Object::Array(annots)) = self.get_key(&pg.dict, b"Annots") else {
                continue;
            };
            for a in annots {
                let Object::Ref(id) = a else { continue };
                let Some(d) = self.get(*id).ok().and_then(Object::as_dict) else {
                    continue;
                };
                if self.get_key(d, b"Subtype").ok().and_then(Object::as_name)
                    != Some(b"FileAttachment")
                {
                    continue;
                }
                let Some(fs) = d.get(b"FS") else { continue };
                if let Some(x) =
                    self.describe(AttachmentSource::Annotation { page, id: *id }, None, fs)
                {
                    out.push(x);
                }
            }
        }
        Ok(out)
    }

    /// The decoded bytes of an attachment listed by
    /// [`Document::attachments`]. Annotations and associated files are
    /// found by object number, so a generation of 0 finds them too.
    pub fn attachment_data(&self, source: &AttachmentSource) -> Result<Vec<u8>> {
        let fs = match source {
            AttachmentSource::Embedded(key) => self
                .embedded_entries()
                .into_iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v),
            // Found by object number, as for annotations.
            AttachmentSource::Associated(id) => self
                .catalog_af()
                .into_iter()
                .find(|r| matches!(r, Object::Ref(x) if x.num == id.num)),
            AttachmentSource::Annotation { page, id } => {
                let tree = self.page_tree()?;
                let pg = tree
                    .pages
                    .get(*page)
                    .ok_or_else(|| invalid("page index out of range"))?;
                let found = match self.get_key(&pg.dict, b"Annots") {
                    Ok(Object::Array(a)) => a.iter().find_map(|o| match o {
                        Object::Ref(r) if r.num == id.num => Some(*r),
                        _ => None,
                    }),
                    _ => None,
                };
                found.and_then(|r| self.get(r).ok()?.as_dict()?.get(b"FS").cloned())
            }
        }
        .ok_or_else(|| invalid("no such attachment"))?;
        let fs = self
            .resolve(&fs)?
            .as_dict()
            .ok_or_else(|| invalid("attachment has no embedded file"))?;
        let s = self
            .ef_stream(fs)
            .ok_or_else(|| invalid("attachment has no embedded file"))?;
        self.decoded(s)
    }

    /// The `/EmbeddedFiles` key that reads as `name`, if any.
    pub fn embedded_key(&self, name: &str) -> Option<Vec<u8>> {
        self.embedded_entries()
            .into_iter()
            .map(|(k, _)| k)
            .find(|k| decode_text(k) == name)
    }

    /// A file specification embedding `data` under `name`: the
    /// `/EmbeddedFile` stream (with `/Params`), and a `/Filespec` with
    /// `/F`, `/UF`, `/EF` and, from `opts`, `/Desc` and `/AFRelationship`.
    /// Shared by [`Document::add_attachment`] and file attachment
    /// annotations.
    pub(crate) fn new_filespec(
        &mut self,
        name: &str,
        data: &[u8],
        opts: &AttachOptions,
    ) -> Result<ObjId> {
        let modified = match &opts.modified {
            Some(m) => Some(
                iso_to_pdf_date(m).ok_or_else(|| invalid("modified must be an ISO 8601 date"))?,
            ),
            None => None,
        };
        let mut params = Dict::new();
        params.push_new(Name::from("Size"), Object::Integer(data.len() as i64));
        let sum = crate::md5::digest(data);
        params.push_new(
            Name::from("CheckSum"),
            Object::String(PdfString {
                bytes: sum.to_vec(),
                hex: true,
            }),
        );
        if let Some(m) = modified {
            params.push_new(Name::from("ModDate"), text_string(&m));
        }
        let mut sd = Dict::new();
        sd.push_new(Name::from("Type"), name_obj("EmbeddedFile"));
        if let Some(m) = &opts.mime {
            sd.push_new(Name::from("Subtype"), name_obj(m));
        }
        sd.push_new(Name::from("Params"), Object::Dict(params));
        let stream = self.add(Object::Stream(Box::new(Stream {
            dict: sd,
            data: StreamData::Owned {
                bytes: data.to_vec(),
                encoded: false,
            },
        })))?;

        let mut ef = Dict::new();
        ef.push_new(Name::from("F"), Object::Ref(stream));
        ef.push_new(Name::from("UF"), Object::Ref(stream));
        // `/F` as 7-bit text for old readers, `/UF` as the real name.
        let ascii: String = name
            .chars()
            .map(|c| {
                if c.is_ascii() && !c.is_ascii_control() {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let mut fs = Dict::new();
        fs.push_new(Name::from("Type"), name_obj("Filespec"));
        fs.push_new(Name::from("F"), text_string(&ascii));
        fs.push_new(Name::from("UF"), text_string(name));
        fs.push_new(Name::from("EF"), Object::Dict(ef));
        if let Some(d) = &opts.description {
            fs.push_new(Name::from("Desc"), text_string(d));
        }
        if let Some(r) = &opts.relationship {
            fs.push_new(Name::from("AFRelationship"), name_obj(r));
        }
        self.add(Object::Dict(fs))
    }

    /// Embed `data` as the attachment `name` (also its file name). An
    /// attachment with that name is replaced.
    pub fn add_attachment(&mut self, name: &str, data: &[u8], opts: &AttachOptions) -> Result<()> {
        if name.is_empty() {
            return Err(invalid("attachment name is empty"));
        }
        let fs = self.new_filespec(name, data, opts)?;

        let key = self
            .embedded_key(name)
            .unwrap_or_else(|| match text_string(name) {
                Object::String(s) => s.bytes,
                _ => name.as_bytes().to_vec(),
            });
        let mut entries: BTreeMap<Vec<u8>, Object> = BTreeMap::new();
        entries.extend(self.embedded_entries());
        let old = entries.insert(key, Object::Ref(fs));
        let mut af = self.catalog_af();
        if let Some(o) = &old {
            af.retain(|x| x != o);
        }
        if opts.relationship.is_some() {
            af.push(Object::Ref(fs));
        }
        self.write_embedded(entries, af)
    }

    /// Remove the embedded file `name` from the name tree and the
    /// catalog's `/AF`. Annotations are left alone.
    pub fn remove_attachment(&mut self, name: &str) -> Result<()> {
        let key = self
            .embedded_key(name)
            .ok_or_else(|| invalid("no embedded file with that name"))?;
        // Rebuilt with `extend`, not `BTreeMap::remove`: its rebalancing
        // code is several KB of WASM for this one map type (D103).
        let mut af = self.catalog_af();
        let mut entries: BTreeMap<Vec<u8>, Object> = BTreeMap::new();
        for (k, v) in self.embedded_entries() {
            if k == key {
                af.retain(|x| *x != v);
            } else {
                entries.insert(k, v);
            }
        }
        self.write_embedded(entries, af)
    }

    /// Write the name tree (removed when empty) and the catalog's `/AF`
    /// (removed when empty).
    fn write_embedded(
        &mut self,
        entries: BTreeMap<Vec<u8>, Object>,
        af: Vec<Object>,
    ) -> Result<()> {
        let root = crate::merge::nav::write_name_tree(self, entries)?;
        let mut cat = self.catalog()?.clone();
        let names_ref = match cat.get(b"Names") {
            Some(Object::Ref(r)) => Some(*r),
            _ => None,
        };
        let mut names = match cat.get(b"Names").map(|n| self.resolve(n)) {
            Some(Ok(Object::Dict(d))) => d.clone(),
            _ => Dict::new(),
        };
        match root {
            Some(r) => {
                names.insert(Name::from("EmbeddedFiles"), Object::Ref(r));
            }
            None => {
                names.remove(b"EmbeddedFiles");
            }
        }
        match names_ref {
            Some(r) => self.set(r, Object::Dict(names)),
            None if names.is_empty() => {
                cat.remove(b"Names");
            }
            None => {
                cat.insert(Name::from("Names"), Object::Dict(names));
            }
        }
        if af.is_empty() {
            cat.remove(b"AF");
        } else {
            cat.insert(Name::from("AF"), Object::Array(af));
        }
        self.set_catalog(cat);
        Ok(())
    }
}
