//! JPEG 2000 (`JPXDecode`) images (#118, D113), decoded by the
//! `hayro-jpeg2000` crate (MIT / Apache-2.0, pure Rust) behind the `jpx`
//! feature. This module adapts it to [`JpxImage`]: limits, PDF's palette
//! rule, and containment of any panic in the crate (D14).

use crate::codecs::{JpxImage, JpxOptions, JpxSpace};

/// Most pixels times channels in one image: 2²⁸, the renderer's image
/// limit (the decoder keeps a 32-bit float per sample while it works).
const MAX_SAMPLES: usize = 1 << 28;

/// Decode JPEG 2000 data (a JP2 file or a bare codestream). `None` when it
/// can't be decoded or is too large.
pub fn decode(data: &[u8], opts: &JpxOptions) -> Option<JpxImage> {
    // The crate isn't held to D14's no-panic rule, so a panic is caught
    // and treated as data that can't be decoded.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode_inner(data, opts)))
        .ok()
        .flatten()
}

fn decode_inner(data: &[u8], opts: &JpxOptions) -> Option<JpxImage> {
    use hayro_jpeg2000::{ColorSpace, DecodeSettings, DecoderContext, Image};
    let settings = DecodeSettings {
        resolve_palette_indices: opts.palette,
        strict: false,
        target_resolution: None,
    };
    let mut img = Image::new(data, &settings).ok()?;
    // Fewer resolution levels for a reduced image (D114). Not for palette
    // indices, which can't be averaged; the crate itself declines for a
    // palette in the JP2 header.
    if opts.scale > 1 && opts.palette {
        let s = u32::try_from(opts.scale.min(8)).ok()?;
        let target = (
            img.width().checked_div(s)?.max(1),
            img.height().checked_div(s)?.max(1),
        );
        let settings = DecodeSettings {
            target_resolution: Some(target),
            ..settings
        };
        img = Image::new(data, &settings).ok()?;
    }
    let (w, h) = (
        usize::try_from(img.width()).ok()?,
        usize::try_from(img.height()).ok()?,
    );
    let channels = usize::from(img.color_space().num_channels());
    let alpha = img.has_alpha();
    let per = channels.checked_add(usize::from(alpha))?;
    let samples = w.checked_mul(h)?.checked_mul(per)?;
    if w == 0 || h == 0 || channels == 0 || samples > MAX_SAMPLES {
        return None;
    }
    let space = match img.color_space() {
        ColorSpace::Gray => JpxSpace::Gray,
        ColorSpace::RGB => JpxSpace::Rgb,
        ColorSpace::CMYK => JpxSpace::Cmyk,
        ColorSpace::Icc { profile, .. } => JpxSpace::Icc(profile.clone()),
        ColorSpace::Unknown { .. } => JpxSpace::Unknown,
    };
    let mut ctx = DecoderContext::default();
    let decoded = img.decode(&mut ctx).ok()?;
    let data = if !opts.palette && channels == 1 && !alpha {
        // Palette indices as they are, not scaled to 8 bits: the PDF's
        // Indexed colour space looks them up (ISO 32000-1 §7.4.9).
        decoded
            .components()
            .first()?
            .samples()
            .get(..w.checked_mul(h)?)?
            .iter()
            .map(|v| v.round().clamp(0.0, 255.0) as u8)
            .collect()
    } else {
        decoded.data_u8()
    };
    (data.len() == samples).then_some(JpxImage {
        width: w,
        height: h,
        channels,
        alpha,
        space,
        data,
    })
}
