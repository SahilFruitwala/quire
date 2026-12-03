//! GIF (#143, D145): the first image of the file, placed on the logical
//! screen. Pixels outside it and the transparent index become a soft mask.
//! Later frames of an animation are not read: a document shows one page per
//! file, as image viewers that print do.

use crate::create::{Image, check_size, from_pixels, indexed, syntax};
use crate::error::Result;

fn le16(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        d.get(i..i.checked_add(2)?)?.try_into().ok()?,
    ))
}

/// The data sub-blocks starting at `pos`: their bytes and the position after.
fn blocks(d: &[u8], mut pos: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    while let Some(&n) = d.get(pos) {
        pos = pos.saturating_add(1);
        if n == 0 {
            break;
        }
        let end = pos.saturating_add(usize::from(n));
        out.extend_from_slice(d.get(pos..end.min(d.len())).unwrap_or(&[]));
        pos = end;
    }
    (out, pos)
}

pub(crate) fn read(d: &[u8], max: u64) -> Result<Image> {
    let bad = || syntax("GIF header truncated");
    let sw = le16(d, 6).ok_or_else(bad)?;
    let sh = le16(d, 8).ok_or_else(bad)?;
    let flags = *d.get(10).ok_or_else(bad)?;
    let mut pos = 13usize;
    let mut global: &[u8] = &[];
    if flags & 0x80 != 0 {
        let n = 3usize << ((flags & 7).saturating_add(1));
        global = d.get(pos..pos.saturating_add(n)).ok_or_else(bad)?;
        pos = pos.saturating_add(n);
    }
    let mut transparent: Option<u8> = None;
    loop {
        match d.get(pos).copied() {
            Some(0x21) => {
                let label = d.get(pos.saturating_add(1)).copied().unwrap_or(0);
                let (body, next) = blocks(d, pos.saturating_add(2));
                if label == 0xF9 && body.first().is_some_and(|p| p & 1 != 0) {
                    transparent = body.get(3).copied();
                }
                pos = next;
            }
            Some(0x2C) => break,
            Some(0x3B) | None => return Err(syntax("GIF has no image")),
            Some(_) => return Err(syntax("GIF block expected")),
        }
    }
    let at = |k: usize| le16(d, pos.saturating_add(k)).ok_or_else(bad);
    let (left, top, fw, fh) = (at(1)?, at(3)?, at(5)?, at(7)?);
    let iflags = *d.get(pos.saturating_add(9)).ok_or_else(bad)?;
    pos = pos.saturating_add(10);
    let mut table = global;
    if iflags & 0x80 != 0 {
        let n = 3usize << ((iflags & 7).saturating_add(1));
        table = d.get(pos..pos.saturating_add(n)).ok_or_else(bad)?;
        pos = pos.saturating_add(n);
    }
    if table.is_empty() {
        return Err(syntax("GIF has no colour table"));
    }
    let min = *d.get(pos).ok_or_else(bad)?;
    let (data, _) = blocks(d, pos.saturating_add(1));
    // The page is the logical screen, grown to hold the image if it is
    // smaller (some encoders write a zero screen).
    let w = u32::from(sw).max(u32::from(left).saturating_add(u32::from(fw)));
    let h = u32::from(sh).max(u32::from(top).saturating_add(u32::from(fh)));
    let (wz, hz, n) = check_size(w, h, 1, max)?;
    let (fwz, fhz) = (usize::from(fw), usize::from(fh));
    let need = fwz.saturating_mul(fhz);
    let px = lzw(&data, min, need)?;
    let mut idx = vec![0u8; n];
    let mut alpha = vec![0u8; n];
    let entries = table.len() / 3;
    let rows: Vec<usize> = if iflags & 0x40 != 0 {
        [(0, 8), (4, 8), (2, 4), (1, 2)]
            .iter()
            .flat_map(|&(s, step)| (s..fhz).step_by(step))
            .collect()
    } else {
        (0..fhz).collect()
    };
    for (k, row) in rows.iter().enumerate() {
        let y = row.saturating_add(usize::from(top));
        for x in 0..fwz {
            let Some(&v) = px.get(k.saturating_mul(fwz).saturating_add(x)) else {
                break; // truncated data: the rest stays transparent
            };
            let xx = x.saturating_add(usize::from(left));
            if xx >= wz || y >= hz {
                continue;
            }
            let o = y.saturating_mul(wz).saturating_add(xx);
            if let (Some(i), Some(a)) = (idx.get_mut(o), alpha.get_mut(o)) {
                *i = if usize::from(v) < entries { v } else { 0 };
                *a = if Some(v) == transparent { 0 } else { 255 };
            }
        }
    }
    Ok(from_pixels(
        w,
        h,
        indexed(table)?,
        &idx,
        Some(&alpha),
        (0.0, 0.0),
        1,
    ))
}

/// GIF's LZW: codes packed from the low bit, width growing to 12 bits.
/// Stops at the end code, at `need` pixels or where the data ends.
fn lzw(data: &[u8], min: u8, need: usize) -> Result<Vec<u8>> {
    if !(1..=11).contains(&min) {
        return Err(syntax("GIF code size"));
    }
    let clear = 1u16 << min;
    let end = clear.saturating_add(1);
    // (prefix, byte, length) per code.
    let mut prefix = vec![0u16; 4096];
    let mut suffix = vec![0u8; 4096];
    let mut len = vec![0u16; 4096];
    for c in 0..clear {
        if let (Some(s), Some(l)) = (suffix.get_mut(usize::from(c)), len.get_mut(usize::from(c))) {
            *s = u8::try_from(c).unwrap_or(0);
            *l = 1;
        }
    }
    let mut out = Vec::with_capacity(need);
    let mut width = u32::from(min).saturating_add(1);
    let mut next = end.saturating_add(1);
    let mut prev: Option<u16> = None;
    let (mut acc, mut nbits, mut i) = (0u32, 0u32, 0usize);
    let mut tmp = Vec::with_capacity(4096);
    while out.len() < need {
        while nbits < width {
            let Some(&b) = data.get(i) else {
                return Ok(out);
            };
            acc |= u32::from(b) << nbits;
            nbits = nbits.saturating_add(8);
            i = i.saturating_add(1);
        }
        let code = u16::try_from(acc & ((1u32 << width).saturating_sub(1))).unwrap_or(0);
        acc >>= width;
        nbits = nbits.saturating_sub(width);
        if code == clear {
            width = u32::from(min).saturating_add(1);
            next = end.saturating_add(1);
            prev = None;
            continue;
        }
        if code == end {
            break;
        }
        let Some(p) = prev else {
            if code >= clear {
                return Ok(out); // corrupt: keep what we have
            }
            out.push(u8::try_from(code).unwrap_or(0));
            prev = Some(code);
            continue;
        };
        // Expand `code` (or prev + first byte of prev, for the KwKwK case).
        let known = code < next;
        let src = if known {
            code
        } else if code == next {
            p
        } else {
            return Ok(out);
        };
        tmp.clear();
        let mut c = src;
        loop {
            tmp.push(suffix.get(usize::from(c)).copied().unwrap_or(0));
            if len.get(usize::from(c)).copied().unwrap_or(1) <= 1 {
                break;
            }
            c = prefix.get(usize::from(c)).copied().unwrap_or(0);
        }
        tmp.reverse();
        let first = tmp.first().copied().unwrap_or(0);
        if !known {
            tmp.push(first);
        }
        out.extend_from_slice(&tmp);
        if next < 4096 {
            let n = usize::from(next);
            let plen = len_of(&len, p).saturating_add(1);
            if let (Some(pp), Some(s), Some(l)) =
                (prefix.get_mut(n), suffix.get_mut(n), len.get_mut(n))
            {
                *pp = p;
                *s = first;
                *l = plen;
            }
            next = next.saturating_add(1);
            if u32::from(next) == 1u32 << width && width < 12 {
                width = width.saturating_add(1);
            }
        }
        prev = Some(code);
    }
    out.truncate(need);
    Ok(out)
}

fn len_of(len: &[u16], c: u16) -> u16 {
    len.get(usize::from(c)).copied().unwrap_or(1)
}
