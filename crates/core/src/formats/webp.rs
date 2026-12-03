//! WebP (#143, D145) through `image-webp`: lossy, lossless and the first
//! frame of an animation. Alpha becomes a soft mask; the EXIF orientation
//! is applied as for JPEG.

use crate::create::{Image, check_size, exif_orientation, from_pixels, name, syntax, unsupported};
use crate::error::Result;
use image_webp::{DecodingError, WebPDecoder};

pub(crate) fn read(d: &[u8], max: u64) -> Result<Image> {
    let err = |e: DecodingError| match e {
        DecodingError::UnsupportedFeature(_) => unsupported("WebP feature"),
        _ => syntax(&format!("WebP: {e}")),
    };
    let mut dec = WebPDecoder::new(std::io::Cursor::new(d)).map_err(err)?;
    let (w, h) = dec.dimensions();
    let alpha = dec.has_alpha();
    let ch = if alpha { 4 } else { 3 };
    let (wz, hz, n) = check_size(w, h, ch, max)?;
    dec.set_memory_limit(usize::try_from(max).unwrap_or(usize::MAX));
    let mut buf = vec![0u8; n];
    dec.read_image(&mut buf).map_err(err)?;
    let orient = match dec.exif_metadata() {
        Ok(Some(x)) => exif_orientation(x.strip_prefix(b"Exif\0\0").unwrap_or(&x)),
        _ => 1,
    };
    if !alpha {
        return Ok(from_pixels(
            w,
            h,
            name("DeviceRGB"),
            &buf,
            None,
            (0.0, 0.0),
            orient,
        ));
    }
    let px = wz.saturating_mul(hz);
    let mut rgb = Vec::with_capacity(px.saturating_mul(3));
    let mut a = Vec::with_capacity(px);
    for p in buf.as_chunks::<4>().0 {
        rgb.extend_from_slice(p.get(..3).unwrap_or(&[0, 0, 0]));
        a.push(p.get(3).copied().unwrap_or(255));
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
