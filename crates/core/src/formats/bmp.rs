//! BMP (#143, D145): Windows bitmaps with the core, info, V4 and V5 headers.
//! 1, 4 and 8 bits through a palette (also RLE4 and RLE8), 16, 24 and 32
//! bits (bit fields included); alpha only where a mask names it. The
//! resolution comes from the pixels-per-metre fields.

use crate::create::{Image, check_size, from_pixels, indexed, name, syntax, unsupported};
use crate::error::Result;

fn le16(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        d.get(i..i.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn le32(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        d.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// One channel from a bit field, scaled to 8 bits.
fn field(v: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).trailing_ones().min(32);
    let x = u64::from((v & mask) >> shift);
    let top = (1u64 << bits).saturating_sub(1);
    u8::try_from(x.saturating_mul(255).checked_div(top).unwrap_or(0)).unwrap_or(255)
}

pub(crate) fn read(d: &[u8], max: u64) -> Result<Image> {
    let bad = || syntax("BMP header truncated");
    let off = usize::try_from(le32(d, 10).ok_or_else(bad)?).map_err(|_| bad())?;
    let hs = usize::try_from(le32(d, 14).ok_or_else(bad)?).map_err(|_| bad())?;
    let (w, h, bpp, comp, ppm, used, pal_entry) = if hs == 12 {
        let w = i64::from(le16(d, 18).ok_or_else(bad)?);
        let h = i64::from(le16(d, 20).ok_or_else(bad)? as i16);
        (
            w,
            h,
            le16(d, 24).ok_or_else(bad)?,
            0u32,
            (0, 0),
            0u32,
            3usize,
        )
    } else if hs >= 40 {
        let w = i64::from(le32(d, 18).ok_or_else(bad)? as i32);
        let h = i64::from(le32(d, 22).ok_or_else(bad)? as i32);
        let bpp = le16(d, 28).ok_or_else(bad)?;
        let comp = le32(d, 30).ok_or_else(bad)?;
        let ppm = (
            le32(d, 38).ok_or_else(bad)? as i32,
            le32(d, 42).ok_or_else(bad)? as i32,
        );
        (w, h, bpp, comp, ppm, le32(d, 46).ok_or_else(bad)?, 4)
    } else {
        return Err(unsupported("BMP header size"));
    };
    let top_down = h < 0;
    let w = u32::try_from(w).map_err(|_| syntax("BMP width"))?;
    let h = u32::try_from(h.unsigned_abs()).map_err(|_| syntax("BMP height"))?;
    // Bit fields: in the header from V2 on, else after an info header.
    let masks_at = 14usize.saturating_add(40);
    let mut masks: Option<[u32; 4]> = None;
    let mut pal_at = 14usize.saturating_add(hs);
    match comp {
        0..=2 => {}
        3 | 6 => {
            let n: usize = if comp == 6 || hs >= 56 { 4 } else { 3 };
            let m = |k: usize| le32(d, masks_at.saturating_add(k.saturating_mul(4)));
            masks = Some([
                m(0).ok_or_else(bad)?,
                m(1).ok_or_else(bad)?,
                m(2).ok_or_else(bad)?,
                if n == 4 { m(3).ok_or_else(bad)? } else { 0 },
            ]);
            if hs == 40 {
                pal_at = pal_at.saturating_add(n.saturating_mul(4));
            }
        }
        4 | 5 => return Err(unsupported("BMP holding a JPEG or PNG")),
        _ => return Err(unsupported("BMP compression")),
    }
    if hs >= 56 && comp == 0 {
        // V3+ headers may name an alpha mask even without bit fields.
        let a = le32(d, masks_at.saturating_add(12)).unwrap_or(0);
        if bpp == 32 && a != 0 {
            masks = Some([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, a]);
        }
    }
    let dpi = (
        f64::from(ppm.0.max(0)) * 0.0254,
        f64::from(ppm.1.max(0)) * 0.0254,
    );
    let pixels = d
        .get(off..)
        .ok_or_else(|| syntax("BMP pixel data missing"))?;
    match bpp {
        1 | 4 | 8 => {
            if (comp == 1 && bpp != 8) || (comp == 2 && bpp != 4) || comp >= 3 {
                return Err(syntax("BMP compression does not match its depth"));
            }
            let (wz, hz, n) = check_size(w, h, 1, max)?;
            let count = if used == 0 || used > 1 << bpp {
                1usize << bpp
            } else {
                usize::try_from(used).unwrap_or(256)
            };
            let mut pal = Vec::with_capacity(count.saturating_mul(3));
            for k in 0..count {
                let at = pal_at.saturating_add(k.saturating_mul(pal_entry));
                match d.get(at..at.saturating_add(3)) {
                    Some([b, g, r]) => pal.extend_from_slice(&[*r, *g, *b]),
                    _ if k > 0 => break,
                    _ => return Err(syntax("BMP palette truncated")),
                }
            }
            let entries = pal.len() / 3;
            let mut idx = vec![0u8; n];
            if comp == 0 {
                let bits = usize::from(bpp);
                let stride = wz.saturating_mul(bits).div_ceil(32).saturating_mul(4);
                for y in 0..hz {
                    let src_row = if top_down {
                        y
                    } else {
                        hz.saturating_sub(1).saturating_sub(y)
                    };
                    let row = pixels
                        .get(src_row.saturating_mul(stride)..)
                        .ok_or_else(|| syntax("BMP pixel data truncated"))?;
                    for x in 0..wz {
                        let bit = x.saturating_mul(bits);
                        let byte = row.get(bit / 8).copied().unwrap_or(0);
                        let shift = 8usize.saturating_sub(bits).saturating_sub(bit % 8);
                        let v = (byte >> shift) & ((1u16 << bits).saturating_sub(1) as u8);
                        if let Some(o) = idx.get_mut(y.saturating_mul(wz).saturating_add(x)) {
                            *o = v;
                        }
                    }
                }
            } else {
                rle(pixels, &mut idx, wz, hz, comp == 2);
            }
            for v in &mut idx {
                if usize::from(*v) >= entries {
                    *v = 0;
                }
            }
            Ok(from_pixels(w, h, indexed(&pal)?, &idx, None, dpi, 1))
        }
        16 | 24 | 32 => {
            if comp != 0 && comp != 3 && comp != 6 {
                return Err(syntax("BMP compression does not match its depth"));
            }
            let [rm, gm, bm, am] = masks.unwrap_or(match bpp {
                16 => [0x7C00, 0x03E0, 0x001F, 0],
                _ => [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0],
            });
            let (wz, hz, n) = check_size(w, h, 3, max)?;
            let bytes = usize::from(bpp / 8);
            let stride = wz.saturating_mul(bytes).div_ceil(4).saturating_mul(4);
            let mut rgb = vec![0u8; n];
            let mut alpha = vec![255u8; wz.saturating_mul(hz)];
            for y in 0..hz {
                let src_row = if top_down {
                    y
                } else {
                    hz.saturating_sub(1).saturating_sub(y)
                };
                let row = pixels
                    .get(src_row.saturating_mul(stride)..)
                    .ok_or_else(|| syntax("BMP pixel data truncated"))?;
                for x in 0..wz {
                    let at = x.saturating_mul(bytes);
                    let mut v = 0u32;
                    for k in 0..bytes {
                        let b = row.get(at.saturating_add(k)).copied().unwrap_or(0);
                        v |= u32::from(b) << (8usize.saturating_mul(k) as u32);
                    }
                    let p = y.saturating_mul(wz).saturating_add(x);
                    let o = p.saturating_mul(3);
                    if let Some(px) = rgb.get_mut(o..o.saturating_add(3)) {
                        px.copy_from_slice(&[field(v, rm), field(v, gm), field(v, bm)]);
                    }
                    if am != 0
                        && let Some(a) = alpha.get_mut(p)
                    {
                        *a = field(v, am);
                    }
                }
            }
            // An alpha channel that is all zero is unused, not invisible.
            let alpha = (am != 0 && alpha.iter().any(|a| *a != 0)).then_some(alpha);
            Ok(from_pixels(
                w,
                h,
                name("DeviceRGB"),
                &rgb,
                alpha.as_deref(),
                dpi,
                1,
            ))
        }
        _ => Err(unsupported("BMP bit depth")),
    }
}

/// RLE8 or RLE4 into top-down indices; what the data skips stays 0.
fn rle(src: &[u8], out: &mut [u8], w: usize, h: usize, four: bool) {
    let (mut x, mut y) = (0usize, 0usize); // y counts from the bottom
    let mut i = 0usize;
    let mut put = |x: usize, y: usize, v: u8| {
        if x < w && y < h {
            let row = h.saturating_sub(1).saturating_sub(y);
            if let Some(o) = out.get_mut(row.saturating_mul(w).saturating_add(x)) {
                *o = v;
            }
        }
    };
    while let (Some(&a), Some(&b)) = (src.get(i), src.get(i.saturating_add(1))) {
        i = i.saturating_add(2);
        if a > 0 {
            for k in 0..usize::from(a) {
                let v = if four {
                    if k % 2 == 0 { b >> 4 } else { b & 15 }
                } else {
                    b
                };
                put(x, y, v);
                x = x.saturating_add(1);
            }
            continue;
        }
        match b {
            0 => {
                x = 0;
                y = y.saturating_add(1);
            }
            1 => return,
            2 => {
                let dx = src.get(i).copied().unwrap_or(0);
                let dy = src.get(i.saturating_add(1)).copied().unwrap_or(0);
                i = i.saturating_add(2);
                x = x.saturating_add(usize::from(dx));
                y = y.saturating_add(usize::from(dy));
            }
            n => {
                let n = usize::from(n);
                let len = if four { n.div_ceil(2) } else { n };
                for k in 0..n {
                    let v = if four {
                        let byte = src.get(i.saturating_add(k / 2)).copied().unwrap_or(0);
                        if k % 2 == 0 { byte >> 4 } else { byte & 15 }
                    } else {
                        src.get(i.saturating_add(k)).copied().unwrap_or(0)
                    };
                    put(x, y, v);
                    x = x.saturating_add(1);
                }
                // Absolute runs are padded to 16 bits.
                i = i.saturating_add(len.saturating_add(len % 2));
            }
        }
        if y >= h {
            return;
        }
    }
}
