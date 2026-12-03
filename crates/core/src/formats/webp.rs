//! WebP (#143, D145): lossy, lossless and the first frame of an animation,
//! through the WebP decoder in [`Codecs`]. That is `image-webp` with the
//! `webp` feature (on by default); the WASM core leaves it out and takes it
//! from the optional codecs module (D68). Alpha becomes a soft mask, and
//! the EXIF orientation is applied as for JPEG.

use crate::codecs::Codecs;
#[cfg(feature = "webp")]
use crate::codecs::{JpxImage, JpxSpace};
use crate::create::{Image, check_size, exif_orientation, from_pixels, name, syntax, unsupported};
use crate::error::Result;

fn le32(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        d.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// The orientation in the file's `EXIF` chunk, 1 when there is none.
fn orientation(d: &[u8]) -> u8 {
    let mut at = 12usize;
    while let (Some(tag), Some(len)) = (
        d.get(at..at.saturating_add(4)),
        le32(d, at.saturating_add(4)),
    ) {
        let start = at.saturating_add(8);
        let len = usize::try_from(len).unwrap_or(usize::MAX);
        if tag == b"EXIF" {
            let body = d
                .get(start..start.saturating_add(len).min(d.len()))
                .unwrap_or(&[]);
            return exif_orientation(body.strip_prefix(b"Exif\0\0").unwrap_or(body));
        }
        at = start.saturating_add(len).saturating_add(len % 2);
    }
    1
}

pub(crate) fn read(d: &[u8], max: u64, codecs: &Codecs) -> Result<Image> {
    if !codecs.has_webp() {
        return Err(unsupported("WebP needs a WebP decoder (the codecs module)"));
    }
    let img = codecs
        .webp(d, max)
        .ok_or_else(|| syntax("WebP data can't be decoded, or is too large"))?;
    let w = u32::try_from(img.width).map_err(|_| syntax("WebP width"))?;
    let h = u32::try_from(img.height).map_err(|_| syntax("WebP height"))?;
    let (wz, hz, n) = check_size(w, h, if img.alpha { 4 } else { 3 }, max)?;
    if img.channels != 3 || img.data.len() != n {
        return Err(syntax("WebP decoder returned the wrong size"));
    }
    let orient = orientation(d);
    if !img.alpha {
        return Ok(from_pixels(
            w,
            h,
            name("DeviceRGB"),
            &img.data,
            None,
            (0.0, 0.0),
            orient,
        ));
    }
    let px = wz.saturating_mul(hz);
    let mut rgb = Vec::with_capacity(px.saturating_mul(3));
    let mut a = Vec::with_capacity(px);
    for p in img.data.as_chunks::<4>().0 {
        let [r, g, b, al] = *p;
        rgb.extend_from_slice(&[r, g, b]);
        a.push(al);
    }
    Ok(from_pixels(
        w,
        h,
        name("DeviceRGB"),
        &rgb,
        Some(&a),
        (0.0, 0.0),
        orient,
    ))
}

/// Decode with `image-webp`: RGB or RGBA, at most `max` bytes.
#[cfg(feature = "webp")]
pub(crate) fn decode(d: &[u8], max: u64) -> Option<JpxImage> {
    let mut dec = image_webp::WebPDecoder::new(std::io::Cursor::new(d)).ok()?;
    let (w, h) = dec.dimensions();
    let alpha = dec.has_alpha();
    let n = dec
        .output_buffer_size()
        .filter(|n| u64::try_from(*n).is_ok_and(|n| n <= max))?;
    dec.set_memory_limit(usize::try_from(max).unwrap_or(usize::MAX));
    let mut buf = vec![0u8; n];
    dec.read_image(&mut buf).ok()?;
    Some(JpxImage {
        width: usize::try_from(w).ok()?,
        height: usize::try_from(h).ok()?,
        channels: 3,
        alpha,
        space: JpxSpace::Rgb,
        data: buf,
    })
}
