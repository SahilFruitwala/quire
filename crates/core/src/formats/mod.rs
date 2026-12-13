//! Documents from files that aren't PDF (#143, D145): comic book archives
//! (CBZ/ZIP, CBT/TAR) and images (JPEG, PNG, BMP, GIF, TIFF, WebP), one
//! page per image, built as `images_to_pdf` builds them. The result is an
//! ordinary [`Document`]: it renders, extracts, converts and saves as PDF.
//!
//! [`open`] tells the format from the bytes. A file with `%PDF-` in its
//! first 1024 bytes is always PDF, so a PDF that happens to start with
//! another format's signature still opens as PDF.

pub(crate) mod bmp;
pub(crate) mod gif;
pub(crate) mod tar;
pub(crate) mod tiff;
pub(crate) mod webp;
pub(crate) mod zip;

use crate::create::{ImagesOptions, is_image, page, read_all};
use crate::document::{Document, OpenOptions};
use crate::error::{Error, ErrorKind, LimitKind, Result, Warning, WarningCode};
use std::cmp::Ordering;

/// The kinds of file [`open`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Pdf,
    /// A ZIP archive of images (CBZ).
    Zip,
    /// A TAR archive of images (CBT).
    Tar,
    /// A single image file (a TIFF may hold several pages).
    Image,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Pdf => "pdf",
            Format::Zip => "cbz",
            Format::Tar => "cbt",
            Format::Image => "image",
        }
    }
}

/// The format of `data`, from its first bytes. Anything unrecognised is
/// PDF, which the lenient reader may still recover.
pub fn detect(data: &[u8]) -> Format {
    if crate::looks_like_pdf(data) {
        Format::Pdf
    } else if data.starts_with(b"PK\x03\x04") || data.starts_with(b"PK\x05\x06") {
        Format::Zip
    } else if is_image(data) {
        Format::Image
    } else if tar::is_tar(data) {
        Format::Tar
    } else {
        Format::Pdf
    }
}

/// Open a PDF, a comic book archive or an image as a document.
pub fn open(data: impl Into<Vec<u8>>, opts: OpenOptions) -> Result<Document> {
    let data = data.into();
    match detect(&data) {
        Format::Pdf => Document::open(data, opts),
        f => open_as(&data, f, opts),
    }
}

/// Open `data` as `format`, whatever its bytes look like.
#[inline(never)] // D195: out of line, cold on a first call
pub fn open_as(data: &[u8], format: Format, opts: OpenOptions) -> Result<Document> {
    if data.len() as u64 > opts.limits.max_file_size {
        return Err(Error::limit(
            LimitKind::FileSize,
            "file is larger than the file-size limit",
        ));
    }
    if format == Format::Pdf {
        return Document::open(data.to_vec(), opts);
    }
    let max = opts.limits.max_stream_decoded;
    let codecs = opts.codecs.clone();
    let total_max = opts.limits.max_total_decoded;
    let mut doc = Document::empty(opts);
    let iopts = ImagesOptions::default();
    let mut leaves = Vec::new();
    match format {
        Format::Image | Format::Pdf => {
            for img in read_all(data, max, &codecs)? {
                leaves.push(page(&mut doc, img, &iopts)?);
            }
        }
        Format::Zip | Format::Tar => {
            let mut files: Vec<(Vec<u8>, Result<Vec<u8>>)> = match format {
                Format::Zip => zip::entries(data)
                    .ok_or_else(|| Error::new(ErrorKind::Syntax, "ZIP has no central directory"))?
                    .into_iter()
                    .filter(|e| wanted(&e.name))
                    .map(|e| {
                        let d = e.data(max);
                        (e.name, d)
                    })
                    .collect(),
                _ => tar::entries(data)
                    .into_iter()
                    .filter(|e| wanted(&e.name))
                    .map(|e| (e.name, Ok(e.data.to_vec())))
                    .collect(),
            };
            crate::sortkey::sort_by(&mut files, |a, b| natural_cmp(&a.0, &b.0).is_lt());
            let mut total = 0u64;
            for (name, d) in files {
                let shown = String::from_utf8_lossy(&name).into_owned();
                let imgs = d.and_then(|d| {
                    total = total.saturating_add(d.len() as u64);
                    if total > total_max {
                        return Err(Error::limit(
                            LimitKind::TotalDecoded,
                            "archive is larger than the total decode limit",
                        ));
                    }
                    read_all(&d, max, &codecs)
                });
                match imgs {
                    Ok(imgs) => {
                        for img in imgs {
                            leaves.push(page(&mut doc, img, &iopts)?);
                        }
                    }
                    Err(e) if matches!(e.kind, ErrorKind::Limit(_)) => return Err(e),
                    Err(e) => doc.warn(Warning::about(
                        WarningCode::UnreadableImage,
                        None,
                        format!("{shown}: {}", e.message()),
                    ))?,
                }
            }
        }
    }
    if leaves.is_empty() {
        return Err(Error::new(
            ErrorKind::Syntax,
            "archive holds no readable image",
        ));
    }
    crate::merge::build_tree(&mut doc, leaves)?;
    Ok(doc)
}

/// Names in reading order: case ignored, runs of digits compared as
/// numbers, so `page2` comes before `page10`.
fn natural_cmp(a: &[u8], b: &[u8]) -> Ordering {
    let (mut i, mut j) = (0usize, 0usize);
    loop {
        match (a.get(i), b.get(j)) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let run = |s: &[u8], k: usize| {
                    let e = s
                        .get(k..)
                        .map_or(0, |t| t.iter().take_while(|c| c.is_ascii_digit()).count());
                    k.saturating_add(e)
                };
                let (ei, ej) = (run(a, i), run(b, j));
                let trim = |s: &[u8], from: usize, to: usize| -> Vec<u8> {
                    let d = s.get(from..to).unwrap_or(&[]);
                    let z = d.iter().take_while(|c| **c == b'0').count();
                    d.get(z..).unwrap_or(&[]).to_vec()
                };
                let (na, nb) = (trim(a, i, ei), trim(b, j, ej));
                let o = na.len().cmp(&nb.len()).then_with(|| na.cmp(&nb));
                if o != Ordering::Equal {
                    return o;
                }
                (i, j) = (ei, ej);
            }
            (Some(x), Some(y)) => {
                let o = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                i = i.saturating_add(1);
                j = j.saturating_add(1);
            }
        }
    }
}

/// Archive members that are images: by extension, leaving out folders,
/// hidden files and macOS resource forks.
fn wanted(name: &[u8]) -> bool {
    let base = name
        .rsplit(|b| *b == b'/' || *b == b'\\')
        .next()
        .unwrap_or(name);
    if base.is_empty() || base.starts_with(b".") || name.windows(9).any(|w| w == b"__MACOSX/") {
        return false;
    }
    let ext = base
        .rsplit(|b| *b == b'.')
        .next()
        .unwrap_or(&[])
        .to_ascii_lowercase();
    matches!(
        ext.as_slice(),
        b"jpg" | b"jpeg" | b"jpe" | b"jfif" | b"png" | b"gif" | b"bmp" | b"tif" | b"tiff" | b"webp"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v: Vec<&[u8]> = vec![b"p10.jpg", b"P2.jpg", b"p1.jpg", b"p02b.jpg", b"a/p3.jpg"];
        crate::sortkey::sort_by(&mut v, |a, b| natural_cmp(a, b).is_lt());
        assert_eq!(
            v,
            [
                &b"a/p3.jpg"[..],
                b"p1.jpg",
                b"P2.jpg",
                b"p02b.jpg",
                b"p10.jpg"
            ]
        );
    }

    #[test]
    fn wanted_names() {
        assert!(wanted(b"vol 1/001.JPG"));
        assert!(!wanted(b"__MACOSX/vol/._001.jpg"));
        assert!(!wanted(b"vol/.hidden.png"));
        assert!(!wanted(b"ComicInfo.xml"));
        assert!(!wanted(b"vol/"));
    }

    #[test]
    fn detects() {
        assert_eq!(detect(b"junk%PDF-1.7"), Format::Pdf);
        assert_eq!(detect(b"PK\x03\x04...%PDF-1.4"), Format::Pdf);
        assert_eq!(detect(b"PK\x03\x04rest"), Format::Zip);
        assert_eq!(detect(b"GIF89a......"), Format::Image);
        assert_eq!(detect(b"hello"), Format::Pdf);
    }
}

#[cfg(test)]
mod fixtures;
