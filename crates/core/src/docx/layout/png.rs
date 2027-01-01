//! The pictures of a document: PNG files as Quire writes them, read back to
//! turn them or to save them as JPEG.

use crate::error::Diagnostics;
use crate::object::{Dict, Name, Object};

/// Most pixels of an image that is read back.
const MAX_PIXELS: usize = 40_000_000;

/// Decoded samples: 1 (gray), 2 (gray, alpha), 3 (RGB) or 4 (RGBA) a pixel.
pub(super) struct Samples {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub data: Vec<u8>,
}

fn word(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// Read an 8-bit, non-interlaced PNG.
pub(super) fn decode(file: &[u8]) -> Option<Samples> {
    let mut at = 8;
    let (mut width, mut height, mut channels) = (0, 0, 0);
    let mut idat = Vec::new();
    while let Some(len) = word(file, at) {
        let len = len as usize;
        let kind = file.get(at.checked_add(4)?..at.checked_add(8)?)?;
        let body = file.get(at.checked_add(8)?..at.checked_add(8)?.checked_add(len)?)?;
        match kind {
            b"IHDR" => {
                width = word(body, 0)? as usize;
                height = word(body, 4)? as usize;
                if body.get(8) != Some(&8) || body.get(12) != Some(&0) {
                    return None;
                }
                channels = match body.get(9)? {
                    0 => 1,
                    2 => 3,
                    4 => 2,
                    6 => 4,
                    _ => return None,
                };
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        at = at.checked_add(len)?.checked_add(12)?;
    }
    let pixels = width.checked_mul(height)?;
    if pixels == 0 || pixels > MAX_PIXELS || channels == 0 {
        return None;
    }
    let size = pixels.checked_mul(channels)?;
    // PNG's filtered rows are what PDF's predictor 15 holds.
    let mut parms = Dict::new();
    for (key, value) in [
        ("Predictor", 15),
        ("Colors", channels),
        ("Columns", width),
        ("BitsPerComponent", 8),
    ] {
        parms.insert(Name::new(key), Object::Integer(i64::try_from(value).ok()?));
    }
    let mut dict = Dict::new();
    dict.insert(Name::new("Filter"), Object::Name(Name::new("FlateDecode")));
    dict.insert(Name::new("DecodeParms"), Object::Dict(parms));
    let cap = size.checked_add(height)? as u64;
    let data =
        crate::filters::decode(&idat, &dict, cap, 0, &mut Diagnostics::new(false, 1)).ok()?;
    (data.len() == size).then_some(Samples {
        width,
        height,
        channels,
        data,
    })
}

impl Samples {
    /// Whether every pixel is opaque.
    fn opaque(&self) -> bool {
        match self.channels {
            2 | 4 => self
                .data
                .chunks_exact(self.channels)
                .all(|p| p.last() == Some(&255)),
            _ => true,
        }
    }

    /// As a PNG file.
    pub fn png(&self) -> Option<Vec<u8>> {
        let colour_type = match self.channels {
            1 => 0,
            2 => 4,
            3 => 2,
            _ => 6,
        };
        let (w, h) = (
            u32::try_from(self.width).ok()?,
            u32::try_from(self.height).ok()?,
        );
        Some(crate::render::encode::png(&self.data, w, h, colour_type))
    }

    /// As a JPEG of quality 90, when nothing shows through it.
    pub fn jpeg(&self) -> Option<Vec<u8>> {
        if !self.opaque() {
            return None;
        }
        let colours = if self.channels < 3 { 1 } else { 3 };
        let data: Vec<u8> = self
            .data
            .chunks_exact(self.channels.max(1))
            .flat_map(|p| p.iter().take(colours).copied())
            .collect();
        crate::images::encode_jpeg(&data, self.width, self.height, colours, 90)
    }

    /// Turned `quarters` quarter turns clockwise.
    #[allow(clippy::arithmetic_side_effects)] // within the image's size
    pub fn turned(&self, quarters: u8) -> Samples {
        let (w, h, n) = (self.width, self.height, self.channels);
        let (width, height) = if quarters % 2 == 1 { (h, w) } else { (w, h) };
        let mut data = Vec::with_capacity(self.data.len());
        for y in 0..height {
            for x in 0..width {
                let (sx, sy) = match quarters % 4 {
                    1 => (y, h - 1 - x),
                    2 => (w - 1 - x, h - 1 - y),
                    3 => (w - 1 - y, x),
                    _ => (x, y),
                };
                let at = (sy * w + sx) * n;
                data.extend_from_slice(self.data.get(at..at + n).unwrap_or_default());
            }
        }
        Samples {
            width,
            height,
            channels: n,
            data,
        }
    }
}

/// An image's file for the document: the PNG, or a JPEG of the same pixels
/// when that is less than two thirds of its size.
pub(super) fn smaller(png: Vec<u8>) -> (Vec<u8>, bool) {
    match decode(&png).and_then(|s| s.jpeg()) {
        Some(jpeg) if jpeg.len() < (png.len() / 3).saturating_mul(2) => (jpeg, true),
        _ => (png, false),
    }
}

/// A picture as it must be stored for a page turned `quarters` quarter
/// turns clockwise. One that can't be read stays as it is.
pub(in crate::docx) fn turn(data: Vec<u8>, jpeg: bool, quarters: u8) -> (Vec<u8>, bool) {
    if quarters == 0 {
        return (data, jpeg);
    }
    let samples = if jpeg {
        jpeg_samples(&data)
    } else {
        decode(&data)
    };
    let turned = samples.map(|s| s.turned(quarters));
    let file = turned.and_then(|s| if jpeg { s.jpeg() } else { s.png() });
    match file {
        Some(file) => (file, jpeg),
        None => (data, jpeg),
    }
}

/// The RGB samples of a JPEG, sized by its frame header.
fn jpeg_samples(data: &[u8]) -> Option<Samples> {
    let mut at: usize = 2;
    loop {
        if data.get(at) != Some(&0xFF) {
            return None;
        }
        let marker = *data.get(at.checked_add(1)?)?;
        let len = usize::from(u16::from_be_bytes(
            data.get(at.checked_add(2)?..at.checked_add(4)?)?
                .try_into()
                .ok()?,
        ));
        if (0xC0..=0xC2).contains(&marker) {
            let dim = |i: usize| {
                let b = data.get(at.checked_add(i)?..at.checked_add(i)?.checked_add(2)?)?;
                Some(usize::from(u16::from_be_bytes(b.try_into().ok()?)))
            };
            let (height, width) = (dim(5)?, dim(7)?);
            let channels = usize::from(*data.get(at.checked_add(9)?)?);
            if width.checked_mul(height)? > MAX_PIXELS || !(channels == 1 || channels == 3) {
                return None;
            }
            return Some(Samples {
                width,
                height,
                channels,
                data: crate::images::decode_jpeg(data, width, height, channels)?,
            });
        }
        at = at.checked_add(len)?.checked_add(2)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_round_trips_and_turns() {
        let data: Vec<u8> = (0..6 * 3).collect();
        let s = Samples {
            width: 3,
            height: 2,
            channels: 3,
            data,
        };
        let back = decode(&s.png().unwrap_or_default());
        assert!(back.is_some_and(|b| b.data == s.data && b.width == 3 && b.height == 2));
        let quarter = s.turned(1);
        assert_eq!((quarter.width, quarter.height), (2, 3));
        // The bottom left corner comes to the top left.
        assert_eq!(quarter.data.get(..3), s.data.get(9..12));
        assert_eq!(s.turned(1).turned(3).data, s.data);
        assert_eq!(s.turned(2).turned(2).data, s.data);
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(decode(b"").is_none());
        assert!(decode(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\xff\xff\xff\xff").is_none());
        assert_eq!(turn(vec![1, 2, 3], true, 1).0, vec![1, 2, 3]);
    }
}
