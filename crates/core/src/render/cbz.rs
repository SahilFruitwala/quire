//! Comic book archives of rendered pages (D294): a ZIP holding one PNG or
//! JPEG image a page.
//!
//! The members are stored (method 0), since the images are compressed
//! already, and carry fixed dates, so the same pages give the same file.
//! There is no ZIP64 (PKWARE APPNOTE 4.4): an archive holds at most 65,535
//! pages and stays under 4 GiB. Each image records its resolution (PNG
//! `pHYs`, JFIF density), so a reader can give its page the size in points
//! it had.

use super::encode::crc32;
use super::{Pixmap, RenderCache, RenderOptions};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};

/// Most members a ZIP without ZIP64 counts.
const MAX_PAGES: usize = 0xFFFF;
/// Version 1.0 extracts stored files.
const VERSION_NEEDED: u16 = 10;
/// 1980-01-01, the first MS-DOS date; the time is 0.
const DOS_DATE: u16 = 0x0021;
/// Bytes of a local header, a central directory header and the end record,
/// without names.
const LOCAL: usize = 30;
const CENTRAL: usize = 46;
const END: usize = 22;

/// Whether an archive of `written` bytes of members and `central` bytes of
/// directory can take `data` more under a name of `name` bytes and still
/// give every size and offset in 32 bits (`0xFFFF_FFFF` means ZIP64).
fn fits(written: usize, central: usize, name: usize, data: usize) -> bool {
    let total = [written, central, name, name, data, LOCAL, CENTRAL, END]
        .iter()
        .fold(0u64, |n, &v| n.saturating_add(v as u64));
    total < u64::from(u32::MAX)
}

#[derive(Default)]
struct Zip {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

impl Zip {
    /// Append `data` as the stored file `name`.
    fn add(&mut self, name: &str, data: &[u8]) -> Result<()> {
        if !fits(self.out.len(), self.central.len(), name.len(), data.len()) {
            return Err(Error::new(
                ErrorKind::InvalidArgument,
                "the archive would pass 4 GiB",
            ));
        }
        // `fits` bounds the sizes and the offset.
        let size = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let offset = u32::try_from(self.out.len()).unwrap_or(u32::MAX);
        let name_len = u16::try_from(name.len()).unwrap_or(u16::MAX);
        // What the two headers share: version needed, flags, method, time,
        // date, CRC-32, both sizes, the name's length and no extra field.
        let mut common = Vec::with_capacity(26);
        for v in [VERSION_NEEDED, 0, 0, 0, DOS_DATE] {
            common.extend_from_slice(&v.to_le_bytes());
        }
        for v in [crc32(&[data]), size, size] {
            common.extend_from_slice(&v.to_le_bytes());
        }
        common.extend_from_slice(&name_len.to_le_bytes());
        common.extend_from_slice(&[0, 0]);

        self.out.extend_from_slice(b"PK\x03\x04");
        self.out.extend_from_slice(&common);
        self.out.extend_from_slice(name.as_bytes());
        self.out.extend_from_slice(data);

        // Made by version 0 of MS-DOS; no comment, disk 0, no attributes.
        self.central.extend_from_slice(b"PK\x01\x02\0\0");
        self.central.extend_from_slice(&common);
        self.central.extend_from_slice(&[0; 10]);
        self.central.extend_from_slice(&offset.to_le_bytes());
        self.central.extend_from_slice(name.as_bytes());
        self.count = self.count.saturating_add(1);
        Ok(())
    }

    /// The archive: the members, the central directory and the end record.
    fn finish(mut self) -> Vec<u8> {
        let at = u32::try_from(self.out.len()).unwrap_or(u32::MAX);
        let len = u32::try_from(self.central.len()).unwrap_or(u32::MAX);
        self.out.append(&mut self.central);
        self.out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        for v in [self.count, self.count] {
            self.out.extend_from_slice(&v.to_le_bytes());
        }
        for v in [len, at] {
            self.out.extend_from_slice(&v.to_le_bytes());
        }
        self.out.extend_from_slice(&[0, 0]); // no comment
        self.out
    }
}

/// Write `dpi` (across, down) into the JFIF header a JPEG starts with;
/// a file starting otherwise is left as it is.
fn set_jfif_density(jpeg: &mut [u8], dpi: (f64, f64)) {
    if !jpeg.starts_with(&[0xFF, 0xD8, 0xFF, 0xE0]) || jpeg.get(6..11) != Some(b"JFIF\0") {
        return;
    }
    let dots = |v: f64| (v.is_finite() && v > 0.0).then(|| v.round().clamp(1.0, 65_535.0) as u16);
    let (Some(x), Some(y)) = (dots(dpi.0), dots(dpi.1)) else {
        return;
    };
    // After the version: units (1 = per inch), then both densities.
    if let Some(d) = jpeg.get_mut(13..18).and_then(|d| d.as_mut_array::<5>()) {
        let ([xh, xl], [yh, yl]) = (x.to_be_bytes(), y.to_be_bytes());
        *d = [1, xh, xl, yh, yl];
    }
}

impl Document {
    /// Render `pages` (0-based, in this order; a page may repeat) as a
    /// comic book archive (CBZ, D294): a ZIP of one image a page, named
    /// `0001.png`, `0002.png` and so on. `quality` `None` writes PNG in
    /// `opts.format`, `Some(1..=100)` JPEG at that quality (alpha over
    /// white, as [`Pixmap::to_jpeg`]). Each image records the resolution
    /// that gives its page its size in points back.
    ///
    /// Whole pages only (no [`RenderOptions::region`]). At most 65,535
    /// pages and 4 GiB; a page that fails to render fails the call.
    pub fn render_cbz(
        &self,
        pages: &[usize],
        opts: &RenderOptions,
        quality: Option<u8>,
    ) -> Result<Vec<u8>> {
        let bad = |m: &str| Error::new(ErrorKind::InvalidArgument, m.to_owned());
        if pages.is_empty() {
            return Err(bad("no pages given"));
        }
        if pages.len() > MAX_PAGES {
            return Err(bad("a CBZ holds at most 65535 pages"));
        }
        if quality.is_some_and(|q| !(1..=100).contains(&q)) {
            return Err(bad("quality is 1-100"));
        }
        if opts.region.is_some() {
            return Err(bad("a CBZ holds whole pages, not a region"));
        }
        if opts.transparent && quality.is_some() {
            return Err(bad("JPEG has no transparency; write PNG"));
        }
        // At least 4 digits, and as many as the last number needs, so the
        // names sort in page order however they are compared.
        let digits = pages.len().to_string().len().max(4);
        let ext = if quality.is_some() { "jpg" } else { "png" };
        let mut zip = Zip::default();
        let mut cache = RenderCache::new();
        let mut buf = Vec::new();
        for (n, &page) in (1usize..).zip(pages) {
            let layout = self.render_page_into(page, opts, &mut cache, &mut buf)?;
            let info = self.page_info(page)?;
            let dpi = (
                f64::from(layout.width) / info.width * 72.0,
                f64::from(layout.height) / info.height * 72.0,
            );
            let image = Pixmap::from_layout(layout, std::mem::take(&mut buf));
            let file = match quality {
                None => image.to_png_at(Some(dpi)),
                Some(q) => {
                    let mut jpeg = image.to_jpeg(q)?;
                    set_jfif_density(&mut jpeg, dpi);
                    jpeg
                }
            };
            buf = image.data;
            zip.add(&format!("{n:0digits$}.{ext}"), &file)?;
        }
        Ok(zip.finish())
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::field_reassign_with_default
)]
mod tests {
    use super::*;
    use crate::document::OpenOptions;
    use crate::formats::zip;
    use crate::render::PixelFormat;

    /// Pages of `boxes` points, each with a black square, and `extra` page
    /// entries.
    fn doc(boxes: &[(u32, u32)], extra: &str) -> Document {
        let kids: String = (0..boxes.len())
            .map(|i| format!("{} 0 R ", i + 4))
            .collect();
        let content = "0 0 40 30 re f";
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", boxes.len()),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
        ];
        for (w, h) in boxes {
            objs.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents 3 0 R {extra} >>"
            ));
        }
        let mut out = b"%PDF-1.7\n".to_vec();
        for (i, o) in objs.iter().enumerate() {
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        out.extend(b"trailer\n<< /Root 1 0 R >>\n%%EOF\n");
        Document::open(out, OpenOptions::default()).unwrap()
    }

    fn le(d: &[u8], at: usize, n: usize) -> u64 {
        d[at..at + n]
            .iter()
            .rev()
            .fold(0, |v, &b| (v << 8) | u64::from(b))
    }

    fn be16(d: &[u8], at: usize) -> u16 {
        u16::from_be_bytes([d[at], d[at + 1]])
    }

    /// The `pHYs` pixels per metre of a PNG.
    fn phys(png: &[u8]) -> (u32, u32) {
        let at = png.windows(4).position(|w| w == b"pHYs").unwrap();
        assert_eq!(png[at + 12], 1, "unit");
        let v = |i: usize| u32::from_be_bytes(png[i..i + 4].try_into().unwrap());
        (v(at + 4), v(at + 8))
    }

    #[test]
    fn stored_members_in_the_order_given() {
        let d = doc(&[(100, 200), (300, 150)], "");
        let mut o = RenderOptions::default();
        o.format = PixelFormat::Rgb;
        let cbz = d.render_cbz(&[1, 0, 1], &o, None).unwrap();
        assert_eq!(cbz, d.render_cbz(&[1, 0, 1], &o, None).unwrap());
        let entries = zip::entries(&cbz).unwrap();
        assert_eq!(
            entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
            [&b"0001.png"[..], b"0002.png", b"0003.png"]
        );
        for (e, page) in entries.iter().zip([1, 0, 1]) {
            let got = e.data(u64::MAX).unwrap();
            let want = d
                .render_page(page, &o)
                .unwrap()
                .to_png_at(Some((72.0, 72.0)));
            assert_eq!(got, want);
            assert_eq!(phys(&got), (2835, 2835));
        }
        // The local header: version 10, no flags, stored, the fixed date.
        let data = entries[0].data(u64::MAX).unwrap();
        assert_eq!(&cbz[..4], b"PK\x03\x04");
        assert_eq!(cbz[4..14], [10, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        assert_eq!(le(&cbz, 14, 4), u64::from(crc32(&[&data])));
        assert_eq!(le(&cbz, 18, 4), data.len() as u64);
        assert_eq!(le(&cbz, 22, 4), data.len() as u64);
        assert_eq!((le(&cbz, 26, 2), le(&cbz, 28, 2)), (8, 0));
        assert_eq!(&cbz[30..38], b"0001.png");
        assert_eq!(cbz[38..38 + data.len()], data[..]);
        // The end record and the first directory header.
        let end = cbz.len() - 22;
        assert_eq!(&cbz[end..end + 8], b"PK\x05\x06\0\0\0\0");
        assert_eq!((le(&cbz, end + 8, 2), le(&cbz, end + 10, 2)), (3, 3));
        assert_eq!(le(&cbz, end + 20, 2), 0);
        let (len, at) = (le(&cbz, end + 12, 4), le(&cbz, end + 16, 4));
        assert_eq!(at + len, end as u64);
        assert_eq!(len, 3 * (46 + 8));
        let at = at as usize;
        assert_eq!(&cbz[at..at + 6], b"PK\x01\x02\0\0");
        assert_eq!(cbz[at + 6..at + 30], cbz[4..28]);
        assert_eq!(cbz[at + 30..at + 46], [0; 16]); // to the offset, 0
        assert_eq!(&cbz[at + 46..at + 54], b"0001.png");
    }

    #[test]
    fn jpeg_members_give_their_density() {
        let d = doc(&[(100, 200)], "");
        let mut o = RenderOptions::default();
        o.width = Some(300);
        o.height = Some(600);
        let cbz = d.render_cbz(&[0], &o, Some(90)).unwrap();
        let entries = zip::entries(&cbz).unwrap();
        assert_eq!(entries[0].name, b"0001.jpg");
        let j = entries[0].data(u64::MAX).unwrap();
        assert_eq!(&j[6..11], b"JFIF\0");
        assert_eq!((j[13], be16(&j, 14), be16(&j, 16)), (1, 216, 216));
        let mut plain = d.render_page(0, &o).unwrap().to_jpeg(90).unwrap();
        assert_ne!(j, plain);
        set_jfif_density(&mut plain, (216.0, 216.0));
        assert_eq!(j, plain);
    }

    /// Resolution is per axis, from the page as displayed: turned, and in
    /// its user units.
    #[test]
    fn density_follows_the_displayed_page() {
        let d = doc(&[(100, 200)], "/Rotate 90 /UserUnit 2");
        let mut o = RenderOptions::default();
        o.scale = 0.5;
        let cbz = d.render_cbz(&[0], &o, None).unwrap();
        let png = zip::entries(&cbz).unwrap()[0].data(u64::MAX).unwrap();
        // 400 × 200 points at half a pixel a point.
        assert_eq!(png[16..24], [0, 0, 0, 200, 0, 0, 0, 100]);
        assert_eq!(phys(&png), (1417, 1417));
        // 10.3 points wide take 11 pixels: the two axes differ.
        let d = doc(&[(100, 200)], "/CropBox [0 0 10.3 20]");
        let cbz = d.render_cbz(&[0], &RenderOptions::default(), None).unwrap();
        let png = zip::entries(&cbz).unwrap()[0].data(u64::MAX).unwrap();
        assert_eq!(phys(&png), (3027, 2835));
    }

    #[test]
    fn jfif_density_is_rounded_clamped_or_left_alone() {
        let head = [
            0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 2, 0, 0, 1, 0, 1, 0, 0,
        ];
        let set = |dpi| {
            let mut j = head;
            set_jfif_density(&mut j, dpi);
            j
        };
        let j = set((149.5, 96.4));
        assert_eq!((j[13], be16(&j, 14), be16(&j, 16)), (1, 150, 96));
        assert_eq!(j[18..], head[18..]);
        let j = set((0.01, 1e9));
        assert_eq!((be16(&j, 14), be16(&j, 16)), (1, 65_535));
        for dpi in [(0.0, 72.0), (72.0, f64::NAN), (f64::INFINITY, 72.0)] {
            assert_eq!(set(dpi), head);
        }
        let mut exif = head;
        exif[3] = 0xE1;
        let before = exif;
        set_jfif_density(&mut exif, (300.0, 300.0));
        assert_eq!(exif, before);
        let mut short = [0xFF, 0xD8];
        set_jfif_density(&mut short, (300.0, 300.0));
        assert_eq!(short, [0xFF, 0xD8]);
    }

    #[test]
    fn refusals() {
        let d = doc(&[(100, 200)], "");
        let o = RenderOptions::default();
        let refused = |pages: &[usize], o: &RenderOptions, q| {
            let e = d.render_cbz(pages, o, q).unwrap_err();
            assert_eq!(e.kind, ErrorKind::InvalidArgument, "{e}");
            e.message().to_owned()
        };
        assert!(refused(&[], &o, None).contains("no pages"));
        assert!(refused(&[0], &o, Some(0)).contains("quality"));
        assert!(refused(&[0], &o, Some(101)).contains("quality"));
        assert!(refused(&[1], &o, None).contains("out of range"));
        assert!(refused(&[0, 1], &o, None).contains("out of range"));
        assert!(refused(&vec![0; 65_536], &o, None).contains("65535"));
        let mut region = o.clone();
        region.region = Some([0, 0, 10, 10]);
        assert!(refused(&[0], &region, None).contains("region"));
        let mut clear = o.clone();
        clear.transparent = true;
        assert!(refused(&[0], &clear, Some(80)).contains("transparency"));
        assert!(d.render_cbz(&[0], &clear, None).is_ok());
    }

    #[test]
    fn four_gib_is_refused_before_it_is_written() {
        let max = u32::MAX as usize;
        // One member of 8 name bytes: 30 + 46 + 22 + 16 bytes around it.
        assert!(fits(0, 0, 8, max - 115));
        assert!(!fits(0, 0, 8, max - 114));
        assert!(!fits(max - 1000, 900, 8, 100));
        assert!(!fits(usize::MAX, usize::MAX, 8, usize::MAX));
    }
}
