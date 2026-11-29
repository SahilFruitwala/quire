//! Attachments: list, extract, add, remove (#132, D103).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::attachments::{AttachOptions, AttachmentSource};
use quire_pdf::{Document, ErrorKind, ObjId, OpenOptions, SaveOptions};

fn build(bodies: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{b}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
    );
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// A name tree (kids) with "notes.txt" and "data.csv", an associated file
/// only in /AF, and a file attachment annotation on page 1.
fn sample() -> Document {
    let bytes = build(&[
        "<</Type /Catalog /Pages 2 0 R /Names <</EmbeddedFiles 4 0 R>> /AF [7 0 R 10 0 R]>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>",
        "<</Type /Page /Parent 2 0 R /Annots [12 0 R]>>",
        "<</Kids [5 0 R 6 0 R]>>",
        "<</Limits [(data.csv) (data.csv)] /Names [(data.csv) 7 0 R]>>",
        "<</Limits [(notes.txt) (notes.txt)] /Names [(notes.txt) <</Type /Filespec /F (notes.txt) \
         /Desc (Read me) /EF <</F 9 0 R>>>>]>>",
        "<</Type /Filespec /F (data.csv) /UF (data.csv) /AFRelationship /Data /EF <</F 8 0 R>>>>",
        "<</Type /EmbeddedFile /Subtype /text#2Fcsv /Params <</Size 6 /ModDate (D:20240501102030Z)>> \
         /Length 6>>\nstream\na,b\n1\n\nendstream",
        "<</Length 5>>\nstream\nhello\nendstream",
        "<</Type /Filespec /UF (source.xml) /AFRelationship /Source /EF <</F 11 0 R>>>>",
        "<</Length 4>>\nstream\n<x/>\nendstream",
        "<</Type /Annot /Subtype /FileAttachment /Rect [0 0 10 10] /FS 13 0 R>>",
        "<</Type /Filespec /F (pin.bin) /EF <</F 14 0 R>>>>",
        "<</Length 3>>\nstream\n\u{1}\u{2}\u{3}\nendstream",
    ]);
    Document::open(bytes, OpenOptions::default()).unwrap()
}

#[test]
fn lists_and_extracts() {
    let doc = sample();
    let a = doc.attachments().unwrap();
    let names: Vec<&str> = a.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, ["data.csv", "notes.txt", "source.xml", "pin.bin"]);
    assert_eq!(a[0].mime.as_deref(), Some("text/csv"));
    assert_eq!(a[0].size, Some(6));
    assert_eq!(a[0].modified.as_deref(), Some("2024-05-01T10:20:30Z"));
    assert_eq!(a[0].relationship.as_deref(), Some("Data"));
    assert_eq!(a[1].description.as_deref(), Some("Read me"));
    assert!(a[1].embedded);
    assert_eq!(
        a[2].source,
        AttachmentSource::Associated(ObjId {
            num: 10,
            generation: 0
        })
    );
    assert_eq!(
        a[3].source,
        AttachmentSource::Annotation {
            page: 0,
            id: ObjId {
                num: 12,
                generation: 0
            }
        }
    );
    let data: Vec<Vec<u8>> = a
        .iter()
        .map(|x| doc.attachment_data(&x.source).unwrap())
        .collect();
    assert_eq!(data, [&b"a,b\n1\n"[..], b"hello", b"<x/>", b"\x01\x02\x03"]);
    assert_eq!(
        doc.attachment_data(&AttachmentSource::Embedded(b"nope".to_vec()))
            .unwrap_err()
            .kind,
        ErrorKind::InvalidArgument
    );
}

#[test]
fn adds_replaces_and_removes() {
    let mut doc = sample();
    let mut opts = AttachOptions::default();
    opts.description = Some("Résumé".into());
    opts.mime = Some("application/pdf".into());
    opts.modified = Some("2025-01-02T03:04:05Z".into());
    opts.relationship = Some("Supplement".into());
    doc.add_attachment("Résumé.pdf", b"%PDF-fake", &opts)
        .unwrap();
    // Replacing keeps one entry and drops the old file from /AF.
    doc.add_attachment("data.csv", b"x,y\n", &AttachOptions::default())
        .unwrap();
    assert!(
        doc.add_attachment("", b"", &AttachOptions::default())
            .is_err()
    );

    let mut out = Vec::new();
    doc.save_to(&SaveOptions::default(), &mut out).unwrap();
    let mut doc = Document::open(out, OpenOptions::default()).unwrap();
    let a = doc.attachments().unwrap();
    let names: Vec<&str> = a.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Résumé.pdf",
            "data.csv",
            "notes.txt",
            "source.xml",
            "pin.bin"
        ]
    );
    let r = &a[0];
    assert_eq!(r.file_name, "Résumé.pdf");
    assert_eq!(r.description.as_deref(), Some("Résumé"));
    assert_eq!(r.mime.as_deref(), Some("application/pdf"));
    assert_eq!(r.size, Some(9));
    assert_eq!(r.modified.as_deref(), Some("2025-01-02T03:04:05Z"));
    assert_eq!(r.relationship.as_deref(), Some("Supplement"));
    assert_eq!(doc.attachment_data(&r.source).unwrap(), b"%PDF-fake");
    assert_eq!(doc.attachment_data(&a[1].source).unwrap(), b"x,y\n");
    assert_eq!(a[1].relationship, None);

    doc.remove_attachment("Résumé.pdf").unwrap();
    doc.remove_attachment("data.csv").unwrap();
    doc.remove_attachment("notes.txt").unwrap();
    assert_eq!(
        doc.remove_attachment("notes.txt").unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    let left: Vec<String> = doc
        .attachments()
        .unwrap()
        .into_iter()
        .map(|x| x.name)
        .collect();
    assert_eq!(left, ["source.xml", "pin.bin"]);
    let cat = doc.catalog().unwrap();
    assert!(cat.get(b"Names").is_none());
}

#[test]
fn many_entries_make_a_tree() {
    let mut doc = sample();
    for i in 0..200 {
        doc.add_attachment(
            &format!("f{i:03}.txt"),
            &[i as u8],
            &AttachOptions::default(),
        )
        .unwrap();
    }
    let mut out = Vec::new();
    doc.save_to(&SaveOptions::default(), &mut out).unwrap();
    let doc = Document::open(out, OpenOptions::default()).unwrap();
    let a = doc.attachments().unwrap();
    assert_eq!(a.len(), 204);
    let f150 = a.iter().find(|x| x.name == "f150.txt").unwrap();
    assert_eq!(doc.attachment_data(&f150.source).unwrap(), [150u8]);
}
