//! TIFF (#143, D145): every image in the IFD chain, one page each.
//!
//! - **Compression:** none, CCITT (modified Huffman, Group 3, Group 4),
//!   LZW, JPEG (TIFF 6.0, with `JPEGTables`), Deflate and PackBits; strips
//!   or tiles, chunky or planar. Horizontal differencing (predictor 2) for
//!   8- and 16-bit samples.
//! - **Colour:** bilevel and gray (`WhiteIsZero` inverted), RGB, palette,
//!   CMYK and YCbCr through JPEG; an extra sample marked as alpha becomes a
//!   soft mask. 16-bit samples keep their high byte.
//! - **Passed through:** a single-strip Group 4 image as `CCITTFaxDecode`,
//!   and a single-strip JPEG image as `DCTDecode`, as the JPEG reader does.
//! - **Not read:** BigTIFF, old-style JPEG, floating-point samples, CIE
//!   Lab and uncompressed YCbCr.

use crate::ccitt::{self, FaxParams};
use crate::create::{
    Image, check_size, from_pixels, from_samples, image_dict, indexed, int, jpeg, name, syntax,
    unsupported,
};
use crate::error::{Error, Result};
use crate::flate::inflate_capped;
use crate::object::{Dict, Name, Object};

/// Images read from one file at most; the IFD chain is also checked for loops.
const MAX_PAGES: usize = 10_000;

struct Tiff<'a> {
    d: &'a [u8],
    le: bool,
}

impl Tiff<'_> {
    fn u16(&self, i: usize) -> Option<u16> {
        let b: [u8; 2] = self.d.get(i..i.checked_add(2)?)?.try_into().ok()?;
        Some(if self.le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    fn u32(&self, i: usize) -> Option<u32> {
        let b: [u8; 4] = self.d.get(i..i.checked_add(4)?)?.try_into().ok()?;
        Some(if self.le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }
}

/// One IFD entry: type, count and where its values are.
#[derive(Clone, Copy)]
struct Entry {
    kind: u16,
    count: usize,
    at: usize,
}

struct Ifd {
    entries: Vec<(u16, Entry)>,
}

impl Ifd {
    fn get(&self, tag: u16) -> Option<Entry> {
        self.entries
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, e)| *e)
    }
}

fn size_of(kind: u16) -> Option<usize> {
    Some(match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

impl Tiff<'_> {
    fn ifd(&self, at: usize) -> Option<(Ifd, usize)> {
        let n = usize::from(self.u16(at)?);
        let mut entries = Vec::with_capacity(n.min(512));
        for k in 0..n {
            let e = at.checked_add(2)?.checked_add(k.checked_mul(12)?)?;
            let tag = self.u16(e)?;
            let kind = self.u16(e.checked_add(2)?)?;
            let count = usize::try_from(self.u32(e.checked_add(4)?)?).ok()?;
            let Some(sz) = size_of(kind) else { continue };
            let bytes = sz.checked_mul(count)?;
            let vat = if bytes <= 4 {
                e.checked_add(8)?
            } else {
                usize::try_from(self.u32(e.checked_add(8)?)?).ok()?
            };
            if vat.checked_add(bytes)? > self.d.len() {
                continue; // values outside the file: as if absent
            }
            entries.push((
                tag,
                Entry {
                    kind,
                    count,
                    at: vat,
                },
            ));
        }
        let next = at.checked_add(2)?.checked_add(n.checked_mul(12)?)?;
        let next = usize::try_from(self.u32(next).unwrap_or(0)).ok()?;
        Some((Ifd { entries }, next))
    }

    /// Integer values of an entry (BYTE, SHORT or LONG), at most `cap`.
    fn ints(&self, e: Option<Entry>, cap: usize) -> Vec<u64> {
        let Some(e) = e else { return Vec::new() };
        let n = e.count.min(cap);
        let mut v = Vec::with_capacity(n);
        for k in 0..n {
            let x = match e.kind {
                1 | 7 => self.d.get(e.at.saturating_add(k)).map(|b| u64::from(*b)),
                3 => self
                    .u16(e.at.saturating_add(k.saturating_mul(2)))
                    .map(u64::from),
                4 => self
                    .u32(e.at.saturating_add(k.saturating_mul(4)))
                    .map(u64::from),
                _ => None,
            };
            match x {
                Some(x) => v.push(x),
                None => break,
            }
        }
        v
    }

    fn int(&self, ifd: &Ifd, tag: u16) -> Option<u64> {
        self.ints(ifd.get(tag), 1).first().copied()
    }

    fn rational(&self, ifd: &Ifd, tag: u16) -> Option<f64> {
        let e = ifd.get(tag).filter(|e| e.kind == 5)?;
        let n = f64::from(self.u32(e.at)?);
        let d = f64::from(self.u32(e.at.checked_add(4)?)?);
        (d > 0.0).then(|| n / d)
    }

    fn bytes(&self, e: Option<Entry>) -> Option<&[u8]> {
        let e = e?;
        self.d.get(e.at..e.at.checked_add(e.count)?)
    }
}

pub(crate) fn read(d: &[u8], max: u64) -> Result<Vec<Image>> {
    let t = Tiff {
        d,
        le: d.starts_with(b"II"),
    };
    if t.u16(2) == Some(43) {
        return Err(unsupported("BigTIFF"));
    }
    let mut at = usize::try_from(t.u32(4).ok_or_else(|| syntax("TIFF header truncated"))?)
        .map_err(|_| syntax("TIFF offset"))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    while at != 0 && seen.insert(at) && out.len() < MAX_PAGES {
        let (ifd, next) = t
            .ifd(at)
            .ok_or_else(|| syntax("TIFF directory truncated"))?;
        // Reduced-resolution copies (thumbnails) are not pages.
        if t.int(&ifd, 254).unwrap_or(0) & 1 == 0 {
            let n = out.len().saturating_add(1);
            out.push(
                page(&t, &ifd, max)
                    .map_err(|e| Error::new(e.kind, format!("TIFF page {n}: {}", e.message())))?,
            );
        }
        at = next;
    }
    if out.is_empty() {
        return Err(syntax("TIFF has no image"));
    }
    Ok(out)
}

/// Undo PackBits.
fn packbits(src: &[u8], cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while out.len() < cap {
        let Some(&n) = src.get(i) else { break };
        i = i.saturating_add(1);
        let n = n as i8;
        if n >= 0 {
            let k = usize::from(n.unsigned_abs()).saturating_add(1);
            out.extend_from_slice(
                src.get(i..i.saturating_add(k).min(src.len()))
                    .unwrap_or(&[]),
            );
            i = i.saturating_add(k);
        } else if n != -128 {
            let k = usize::from(n.unsigned_abs()).saturating_add(1);
            let Some(&b) = src.get(i) else { break };
            out.extend(std::iter::repeat_n(b, k));
            i = i.saturating_add(1);
        }
    }
    out.truncate(cap);
    out
}

fn page(t: &Tiff, ifd: &Ifd, max: u64) -> Result<Image> {
    let need = |tag: u16, what: &str| {
        t.int(ifd, tag)
            .ok_or_else(|| syntax(&format!("TIFF has no {what}")))
    };
    let w = u32::try_from(need(256, "width")?).map_err(|_| syntax("TIFF width"))?;
    let h = u32::try_from(need(257, "height")?).map_err(|_| syntax("TIFF height"))?;
    if w == 0 || h == 0 {
        return Err(syntax("TIFF has zero width or height"));
    }
    let comp = t.int(ifd, 259).unwrap_or(1);
    let spp = usize::try_from(t.int(ifd, 277).unwrap_or(1)).unwrap_or(0);
    if !(1..=8).contains(&spp) {
        return Err(unsupported("TIFF samples per pixel"));
    }
    let bps_all = t.ints(ifd.get(258), 8);
    let bps = bps_all.first().copied().unwrap_or(1);
    if bps_all.iter().any(|b| *b != bps) || !matches!(bps, 1 | 2 | 4 | 8 | 16) {
        return Err(unsupported("TIFF bits per sample"));
    }
    if t.int(ifd, 339).is_some_and(|f| f == 3) {
        return Err(unsupported("TIFF floating-point samples"));
    }
    let photo = match t.int(ifd, 262) {
        Some(p) => p,
        None if matches!(comp, 2..=4) => 0,
        None if spp >= 3 => 2,
        None => 1,
    };
    let planar = t.int(ifd, 284).unwrap_or(1) == 2 && spp > 1;
    let predictor = t.int(ifd, 317).unwrap_or(1);
    let fill_lsb = t.int(ifd, 266) == Some(2);
    let orient = t
        .int(ifd, 274)
        .and_then(|o| u8::try_from(o).ok())
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1);
    let unit = t.int(ifd, 296).unwrap_or(2);
    let res = |tag| {
        let r = t.rational(ifd, tag).unwrap_or(0.0);
        match unit {
            2 => r,
            3 => r * 2.54,
            _ => 0.0,
        }
    };
    let dpi = (res(282), res(283));
    let tiled = ifd.get(322).is_some();
    let (offs, counts, cw, ch) = if tiled {
        let tw = u32::try_from(t.int(ifd, 322).unwrap_or(0)).unwrap_or(0);
        let th = u32::try_from(t.int(ifd, 323).unwrap_or(0)).unwrap_or(0);
        if tw == 0 || th == 0 {
            return Err(syntax("TIFF tile size"));
        }
        (324, 325, tw, th)
    } else {
        let rps = t
            .int(ifd, 278)
            .unwrap_or(u64::from(h))
            .clamp(1, u64::from(h));
        (273, 279, w, u32::try_from(rps).unwrap_or(h))
    };
    let across = w.div_ceil(cw);
    let down = h.div_ceil(ch);
    let planes = if planar { spp } else { 1 };
    let chunks = usize::try_from(u64::from(across).saturating_mul(u64::from(down)))
        .ok()
        .and_then(|n| n.checked_mul(planes))
        .filter(|n| *n <= 1 << 24)
        .ok_or_else(|| syntax("TIFF has too many strips or tiles"))?;
    let offsets = t.ints(ifd.get(offs), chunks);
    let mut sizes = t.ints(ifd.get(counts), chunks);
    if offsets.len() < chunks {
        return Err(syntax("TIFF strip or tile offsets missing"));
    }
    if sizes.len() < chunks {
        // Missing byte counts (seen with single strips): up to the file end.
        sizes = offsets
            .iter()
            .map(|o| (t.d.len() as u64).saturating_sub(*o))
            .collect();
    }
    let chunk = |k: usize| -> &[u8] {
        let o = usize::try_from(offsets.get(k).copied().unwrap_or(0)).unwrap_or(usize::MAX);
        let n = usize::try_from(sizes.get(k).copied().unwrap_or(0)).unwrap_or(0);
        t.d.get(o..o.saturating_add(n).min(t.d.len()))
            .unwrap_or(&[])
    };
    let tables = t.bytes(ifd.get(347).filter(|e| matches!(e.kind, 1 | 7)));

    // Pass-through where PDF has the same filter.
    if chunks == 1 && !tiled && !fill_lsb {
        if comp == 4 && spp == 1 && bps == 1 {
            let mut dict = image_dict(w, h, 1, name("DeviceGray"), "CCITTFaxDecode");
            let mut parms = Dict::new();
            parms.insert(Name::from("K"), int(-1));
            parms.insert(Name::from("Columns"), int(w));
            parms.insert(Name::from("Rows"), int(h));
            // Coded white runs are 0 bits, which `BlackIsZero` shows black.
            if photo == 1 {
                parms.insert(Name::from("BlackIs1"), Object::Bool(true));
            }
            dict.insert(Name::from("DecodeParms"), Object::Dict(parms));
            return Ok(Image {
                dict,
                data: chunk(0).to_vec(),
                smask: None,
                w,
                h,
                dpi,
                orient,
            });
        }
        if comp == 7 && matches!(photo, 1 | 2 | 5 | 6) {
            let data = with_tables(chunk(0), tables);
            if let Ok(mut img) = jpeg(&data)
                && img.w == w
                && img.h == h
            {
                (img.dpi, img.orient) = (dpi, orient);
                return Ok(img);
            }
        }
    }

    // Decode into one raster per plane, rows of `row_bytes`.
    let color_ch = match photo {
        0 | 1 | 3 => 1,
        2 | 6 => 3,
        5 => 4,
        _ => return Err(unsupported("TIFF photometric interpretation")),
    };
    if spp < color_ch {
        return Err(syntax("TIFF has fewer samples than its colour needs"));
    }
    if photo == 6 && comp != 7 {
        return Err(unsupported("TIFF uncompressed YCbCr"));
    }
    if photo == 3 && bps > 8 {
        return Err(unsupported("TIFF palette deeper than 8 bits"));
    }
    let per_px = if planar { 1 } else { spp };
    let bits = u64::try_from(per_px).unwrap_or(1).saturating_mul(bps);
    let row_of =
        |px: u32| usize::try_from(u64::from(px).saturating_mul(bits).div_ceil(8)).unwrap_or(0);
    let (wz, hz, _) = check_size(
        w,
        h,
        u64::try_from(spp)
            .unwrap_or(1)
            .saturating_mul(bps.div_ceil(8)),
        max,
    )?;
    // A tile may be larger than its image, but not than the limit: it, not
    // the image, sizes what is decoded. One column of `ch` rows.
    let tile_row = u64::from(cw).saturating_mul(bits).div_ceil(8);
    check_size(1, ch, tile_row, max)?;
    let row_bytes = row_of(w);
    let mut planes_buf: Vec<Vec<u8>> = (0..planes)
        .map(|_| vec![0u8; row_bytes.saturating_mul(hz)])
        .collect();
    let crow = row_of(cw);
    let cwz = usize::try_from(cw).unwrap_or(0);
    let chz = usize::try_from(ch).unwrap_or(0);
    let mut jpeg_out = photo; // YCbCr comes back from JPEG as RGB
    for plane in 0..planes {
        for cy in 0..down {
            for cx in 0..across {
                let k = plane
                    .saturating_mul(
                        usize::try_from(u64::from(across).saturating_mul(u64::from(down)))
                            .unwrap_or(0),
                    )
                    .saturating_add(
                        usize::try_from(
                            u64::from(cy)
                                .saturating_mul(u64::from(across))
                                .saturating_add(u64::from(cx)),
                        )
                        .unwrap_or(0),
                    );
                let mut src = chunk(k).to_vec();
                if fill_lsb {
                    for b in &mut src {
                        *b = b.reverse_bits();
                    }
                }
                // Rows in this strip (the last strip may be shorter).
                let rows_here = if tiled {
                    chz
                } else {
                    chz.min(hz.saturating_sub(usize::try_from(cy).unwrap_or(0).saturating_mul(chz)))
                };
                let want = crow.saturating_mul(rows_here);
                let raw = match comp {
                    1 => src,
                    2..=4 => {
                        if bps != 1 || spp != 1 {
                            return Err(unsupported("TIFF fax image that is not bilevel"));
                        }
                        let opts = t.int(ifd, if comp == 4 { 293 } else { 292 }).unwrap_or(0);
                        let p = FaxParams {
                            k: match comp {
                                4 => -1,
                                3 if opts & 1 != 0 => 1,
                                _ => 0,
                            },
                            columns: cwz,
                            rows: rows_here,
                            byte_align: comp == 2 || (comp == 3 && opts & 4 != 0),
                            black_is_1: true,
                        };
                        // As libtiff: coded white runs are 0 bits, read
                        // through the photometric tag like any other data.
                        ccitt::decode(&src, &p).ok_or_else(|| syntax("TIFF fax data"))?
                    }
                    5 => crate::filters::lzw(&src, true, want, 0)?,
                    7 => {
                        // Before decoding: a JPEG makes 8 bits a sample, and
                        // the tile's size was checked at `bps`.
                        if bps != 8 {
                            return Err(syntax("TIFF JPEG that is not 8-bit"));
                        }
                        let data = with_tables(&src, tables);
                        let comps = if photo == 6 { 3 } else { per_px };
                        let px = crate::images::decode_jpeg(&data, cwz, rows_here.max(1), comps)
                            .or_else(|| crate::images::decode_jpeg(&data, cwz, chz, comps))
                            .ok_or_else(|| syntax("TIFF JPEG data"))?;
                        if photo == 6 {
                            jpeg_out = 2;
                        }
                        px
                    }
                    8 | 32946 => inflate_capped(&src, want).0,
                    32773 => packbits(&src, want),
                    6 => return Err(unsupported("TIFF old-style JPEG")),
                    _ => return Err(unsupported("TIFF compression")),
                };
                let mut raw = raw;
                if raw.len() < want {
                    raw.resize(want, 0); // truncated: the rest stays 0
                }
                if predictor == 2 {
                    undiff(&mut raw, crow, per_px, bps, t.le)?;
                } else if predictor != 1 {
                    return Err(unsupported("TIFF predictor"));
                }
                // Copy rows into place.
                let dst = planes_buf
                    .get_mut(plane)
                    .ok_or_else(|| syntax("TIFF plane"))?;
                let x0 = row_of(cx.saturating_mul(cw));
                let y0 = usize::try_from(cy).unwrap_or(0).saturating_mul(chz);
                let n = crow.min(row_bytes.saturating_sub(x0));
                for r in 0..rows_here {
                    let y = y0.saturating_add(r);
                    if y >= hz {
                        break;
                    }
                    let s = r.saturating_mul(crow);
                    let o = y.saturating_mul(row_bytes).saturating_add(x0);
                    if let (Some(from), Some(to)) = (
                        raw.get(s..s.saturating_add(n)),
                        dst.get_mut(o..o.saturating_add(n)),
                    ) {
                        to.copy_from_slice(from);
                    }
                }
            }
        }
    }
    let photo = if comp == 7 { jpeg_out } else { photo };

    // Bilevel and gray of 1, 2 or 4 bits stay packed.
    let extra = t.ints(ifd.get(338), 8);
    let alpha_at =
        (spp > color_ch && extra.first().is_some_and(|e| matches!(e, 1 | 2))).then_some(color_ch);
    if matches!(photo, 0 | 1) && spp == 1 && bps < 8 {
        let mut rows = planes_buf.into_iter().next().unwrap_or_default();
        if photo == 0 {
            for b in &mut rows {
                *b = !*b;
            }
        }
        let bpc = u8::try_from(bps).unwrap_or(1);
        return Ok(from_samples(
            w,
            h,
            bpc,
            name("DeviceGray"),
            &rows,
            None,
            dpi,
            orient,
        ));
    }

    // Everything else to 8-bit samples.
    let sample = |x: usize, y: usize, s: usize| -> u8 {
        let (buf, idx) = if planar {
            (planes_buf.get(s), x)
        } else {
            (planes_buf.first(), x.saturating_mul(spp).saturating_add(s))
        };
        let Some(buf) = buf else { return 0 };
        let row = y.saturating_mul(row_bytes);
        match bps {
            16 => {
                let b = row.saturating_add(idx.saturating_mul(2));
                buf.get(if t.le { b.saturating_add(1) } else { b })
                    .copied()
                    .unwrap_or(0)
            }
            8 => buf.get(row.saturating_add(idx)).copied().unwrap_or(0),
            _ => {
                let bits = usize::try_from(bps).unwrap_or(1);
                let bit = idx.saturating_mul(bits);
                let byte = buf.get(row.saturating_add(bit / 8)).copied().unwrap_or(0);
                let shift = 8usize.saturating_sub(bits).saturating_sub(bit % 8);
                (byte >> shift) & ((1u16 << bits).saturating_sub(1) as u8)
            }
        }
    };
    let scale = |v: u8| -> u8 {
        match bps {
            1 => v.saturating_mul(255),
            2 => v.saturating_mul(85),
            4 => v.saturating_mul(17),
            _ => v,
        }
    };
    let n = wz.saturating_mul(hz);
    let mut color = Vec::with_capacity(n.saturating_mul(color_ch));
    let mut alpha = alpha_at.map(|_| Vec::with_capacity(n));
    for y in 0..hz {
        for x in 0..wz {
            for c in 0..color_ch {
                let v = sample(x, y, c);
                color.push(match photo {
                    3 => v,
                    0 => 255u8.saturating_sub(scale(v)),
                    _ => scale(v),
                });
            }
            if let (Some(a), Some(k)) = (alpha.as_mut(), alpha_at) {
                a.push(scale(sample(x, y, k)));
            }
        }
    }
    let cs = match photo {
        0 | 1 => name("DeviceGray"),
        2 => name("DeviceRGB"),
        5 => name("DeviceCMYK"),
        _ => {
            let entries = 1usize << bps;
            let map = t.ints(ifd.get(320), entries.saturating_mul(3));
            if map.len() < entries.saturating_mul(3) {
                return Err(syntax("TIFF colour map missing"));
            }
            let mut pal = Vec::with_capacity(entries.saturating_mul(3));
            for i in 0..entries {
                for c in 0..3usize {
                    let v = map
                        .get(c.saturating_mul(entries).saturating_add(i))
                        .copied()
                        .unwrap_or(0);
                    pal.push(u8::try_from(v >> 8).unwrap_or(255));
                }
            }
            indexed(&pal)?
        }
    };
    Ok(from_pixels(w, h, cs, &color, alpha.as_deref(), dpi, orient))
}

/// A JPEG strip with the shared tables: the tables without their EOI,
/// then the strip without its SOI.
fn with_tables(strip: &[u8], tables: Option<&[u8]>) -> Vec<u8> {
    match tables {
        Some(t) if t.len() > 4 && strip.starts_with(&[0xFF, 0xD8]) => {
            let mut v = t.get(..t.len().saturating_sub(2)).unwrap_or(t).to_vec();
            v.extend_from_slice(strip.get(2..).unwrap_or(&[]));
            v
        }
        _ => strip.to_vec(),
    }
}

/// Undo horizontal differencing (predictor 2) row by row.
fn undiff(raw: &mut [u8], row: usize, spp: usize, bps: u64, le: bool) -> Result<()> {
    if row == 0 {
        return Ok(());
    }
    for r in raw.chunks_mut(row) {
        match bps {
            8 => {
                for i in spp..r.len() {
                    let p = r.get(i.saturating_sub(spp)).copied().unwrap_or(0);
                    if let Some(v) = r.get_mut(i) {
                        *v = v.wrapping_add(p);
                    }
                }
            }
            16 => {
                let get = |r: &[u8], i: usize| -> u16 {
                    let a = r.get(i.saturating_mul(2)).copied().unwrap_or(0);
                    let b = r
                        .get(i.saturating_mul(2).saturating_add(1))
                        .copied()
                        .unwrap_or(0);
                    if le {
                        u16::from_le_bytes([a, b])
                    } else {
                        u16::from_be_bytes([a, b])
                    }
                };
                for i in spp..r.len() / 2 {
                    let v = get(r, i).wrapping_add(get(r, i.saturating_sub(spp)));
                    let b = if le { v.to_le_bytes() } else { v.to_be_bytes() };
                    if let Some(o) =
                        r.get_mut(i.saturating_mul(2)..i.saturating_mul(2).saturating_add(2))
                    {
                        o.copy_from_slice(&b);
                    }
                }
            }
            _ => return Err(unsupported("TIFF predictor with fewer than 8 bits")),
        }
    }
    Ok(())
}
