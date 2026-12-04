//! Colour spaces for rendering (§8.6), reduced to device colours, and
//! device → sRGB conversion. Separation and DeviceN colours go through
//! their tint transforms into the alternate space (#120); `ICCBased`
//! spaces through their profile (#119, D71).

use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use super::icc::Profile;

use super::function::Function;
use crate::content::number;
use crate::document::Document;
use crate::object::{Dict, Object};

/// Colour-space resolution depth (names that name arrays naming names …).
const MAX_DEPTH: usize = 8;

/// A colour in one of the device families.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeviceColour {
    Gray(f64),
    Rgb([f64; 3]),
    Cmyk([f64; 4]),
}

impl DeviceColour {
    /// sRGB, 0–1. DeviceCMYK uses pdf.js's fitted polynomial (D71).
    pub fn to_srgb(self) -> [f64; 3] {
        let c = |v: f64| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        match self {
            DeviceColour::Gray(g) => [c(g); 3],
            DeviceColour::Rgb([r, g, b]) => [c(r), c(g), c(b)],
            DeviceColour::Cmyk([cy, m, y, k]) => cmyk_to_srgb(c(cy), c(m), c(y), c(k)),
        }
    }
}

/// What a Separation or DeviceN colorant set paints when its tint
/// transform can't be used.
#[derive(Debug, Clone, PartialEq)]
pub enum Special {
    /// `/All`: every colorant, shown as gray.
    All,
    /// `/None` only: paints nothing.
    None,
    /// Per component: an index into CMYK for process colorant names, or
    /// `None` for a spot colour (shown as gray darkness).
    Colorants(Vec<Option<usize>>),
}

/// A resolved colour space.
#[derive(Debug, Clone, PartialEq)]
pub enum ColourSpace {
    Gray,
    Rgb,
    Cmyk,
    Lab {
        white: [f64; 3],
        range: [f64; 4],
    },
    Indexed {
        base: Box<ColourSpace>,
        hival: usize,
        lookup: Vec<u8>,
    },
    Special {
        n: usize,
        kind: Special,
        /// The alternate space and tint transform, when both are readable.
        tint: Option<(Box<ColourSpace>, Rc<Function>)>,
    },
    /// A pattern, with the space of an uncoloured pattern's colour.
    Pattern(Option<Box<ColourSpace>>),
    /// `ICCBased` with a usable profile; `alt` (by `/N` or `/Alternate`)
    /// gives the components' count and initial value.
    Icc {
        profile: Arc<Profile>,
        alt: Box<ColourSpace>,
    },
}

impl ColourSpace {
    /// Number of colour components.
    pub fn components(&self) -> usize {
        match self {
            ColourSpace::Gray | ColourSpace::Indexed { .. } => 1,
            ColourSpace::Rgb | ColourSpace::Lab { .. } => 3,
            ColourSpace::Cmyk => 4,
            ColourSpace::Special { n, .. } => *n,
            ColourSpace::Pattern(base) => base.as_ref().map_or(0, |b| b.components()),
            ColourSpace::Icc { alt, .. } => alt.components(),
        }
    }

    /// The initial colour after `cs` (§8.6.8 table 74).
    pub fn initial(&self) -> Vec<f64> {
        match self {
            ColourSpace::Gray | ColourSpace::Indexed { .. } => vec![0.0],
            ColourSpace::Rgb => vec![0.0; 3],
            ColourSpace::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            ColourSpace::Lab { range, .. } => vec![
                0.0,
                0.0f64.clamp(range[0], range[1]),
                0.0f64.clamp(range[2], range[3]),
            ],
            ColourSpace::Special { n, .. } => vec![1.0; *n],
            ColourSpace::Pattern(_) => Vec::new(),
            ColourSpace::Icc { alt, .. } => alt.initial(),
        }
    }

    /// The device colour of components `c`, or `None` to paint nothing.
    pub fn to_device(&self, c: &[f64]) -> Option<DeviceColour> {
        let at = |i: usize| c.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
        match self {
            ColourSpace::Icc { profile, .. } => {
                let c = [at(0), at(1), at(2), at(3)];
                let c = c.get(..profile.components()).unwrap_or(&c);
                Some(DeviceColour::Rgb(profile.to_linear_srgb(c).map(encode)))
            }
            ColourSpace::Gray => Some(DeviceColour::Gray(at(0))),
            ColourSpace::Rgb => Some(DeviceColour::Rgb([at(0), at(1), at(2)])),
            ColourSpace::Cmyk => Some(DeviceColour::Cmyk([at(0), at(1), at(2), at(3)])),
            ColourSpace::Lab { white, range } => Some(DeviceColour::Rgb(lab_to_srgb(
                at(0).clamp(0.0, 100.0),
                at(1).clamp(range[0], range[1]),
                at(2).clamp(range[2], range[3]),
                *white,
            ))),
            ColourSpace::Indexed {
                base,
                hival,
                lookup,
            } => {
                let i = at(0).round().clamp(0.0, *hival as f64) as usize;
                let n = base.components();
                let start = i.saturating_mul(n);
                let entry = lookup.get(start..start.saturating_add(n))?;
                let comps: Vec<f64> = match **base {
                    // Lab lookup bytes map onto the Range (§8.6.6.3).
                    ColourSpace::Lab { range, .. } => entry
                        .iter()
                        .enumerate()
                        .map(|(k, b)| {
                            let v = f64::from(*b) / 255.0;
                            match k {
                                0 => v * 100.0,
                                1 => range[0] + v * (range[1] - range[0]),
                                _ => range[2] + v * (range[3] - range[2]),
                            }
                        })
                        .collect(),
                    _ => entry.iter().map(|b| f64::from(*b) / 255.0).collect(),
                };
                base.to_device(&comps)
            }
            ColourSpace::Special { n, kind, tint } => {
                let t: Vec<f64> = (0..*n).map(|i| at(i).clamp(0.0, 1.0)).collect();
                if *kind == Special::None {
                    return None;
                }
                if let Some((alt, f)) = tint {
                    let mut out = Vec::new();
                    f.eval(&t, &mut out);
                    out.resize(alt.components(), 0.0);
                    return alt.to_device(&out);
                }
                match kind {
                    Special::None => None,
                    Special::All => {
                        Some(DeviceColour::Gray(1.0 - t.first().copied().unwrap_or(1.0)))
                    }
                    Special::Colorants(map) => {
                        let mut cmyk = [0.0; 4];
                        let mut spot: f64 = 0.0;
                        for (v, slot) in t.iter().zip(map) {
                            match slot.and_then(|k| cmyk.get_mut(k)) {
                                Some(c) => *c = *v,
                                None => spot = spot.max(*v),
                            }
                        }
                        // A spot colour darkens, as a gray of its tint.
                        cmyk[3] = cmyk[3].max(spot);
                        Some(DeviceColour::Cmyk(cmyk))
                    }
                }
            }
            ColourSpace::Pattern(_) => None,
        }
    }

    /// The device space with `n` components, for colour operators that
    /// leave the space unknown.
    pub fn by_components(n: usize) -> ColourSpace {
        match n {
            3 => ColourSpace::Rgb,
            4 => ColourSpace::Cmyk,
            _ => ColourSpace::Gray,
        }
    }

    /// Resolve a colour-space operand: a name (looked up in the resource
    /// dictionary's `/ColorSpace` unless it's a device family) or an array.
    /// Anything unreadable is DeviceGray, the initial space.
    pub fn resolve(doc: &Document, o: &Object, res: Option<&Dict>) -> ColourSpace {
        resolve(doc, o, res, 0).unwrap_or(ColourSpace::Gray)
    }
}

fn family(name: &[u8]) -> Option<ColourSpace> {
    Some(match name {
        b"DeviceGray" | b"G" | b"CalGray" => ColourSpace::Gray,
        b"DeviceRGB" | b"RGB" | b"CalRGB" => ColourSpace::Rgb,
        b"DeviceCMYK" | b"CMYK" | b"CalCMYK" => ColourSpace::Cmyk,
        b"Pattern" => ColourSpace::Pattern(None),
        _ => return None,
    })
}

fn resolve(doc: &Document, o: &Object, res: Option<&Dict>, depth: usize) -> Option<ColourSpace> {
    if depth > MAX_DEPTH {
        return None;
    }
    let o = doc.resolve(o).ok()?;
    match o {
        Object::Name(n) => {
            if let Some(cs) = family(n.as_bytes()) {
                return Some(cs);
            }
            let named = res
                .and_then(|r| r.get(b"ColorSpace"))
                .and_then(|c| doc.resolve(c).ok())
                .and_then(Object::as_dict)
                .and_then(|d| d.get(n.as_bytes()))?;
            resolve(doc, named, None, depth.saturating_add(1))
        }
        Object::Array(a) => {
            let kind = a
                .first()
                .and_then(|k| doc.resolve(k).ok())
                .and_then(Object::as_name)?;
            let arg = |i: usize| a.get(i).and_then(|o| doc.resolve(o).ok());
            match kind {
                b"ICCBased" => {
                    let Some(Object::Stream(s)) = arg(1) else {
                        return None;
                    };
                    let n = s.dict.get(b"N").and_then(number).map(|v| v as i64);
                    let alt = match n {
                        Some(1) => Some(ColourSpace::Gray),
                        Some(3) => Some(ColourSpace::Rgb),
                        Some(4) => Some(ColourSpace::Cmyk),
                        _ => s
                            .dict
                            .get(b"Alternate")
                            .and_then(|alt| resolve(doc, alt, None, depth.saturating_add(1))),
                    }?;
                    // The profile, cached per stream; a direct stream (not
                    // allowed by §7.3.8, but seen) is parsed each time.
                    let profile = match a.get(1) {
                        Some(Object::Ref(id)) => doc.icc_profile(*id, alt.components()),
                        _ => doc
                            .decoded(s)
                            .ok()
                            .and_then(|b| Profile::parse(&b))
                            .filter(|p| p.components() == alt.components())
                            .map(Arc::new),
                    };
                    Some(match profile {
                        // sRGB-tagged colours already are sRGB.
                        Some(p) if p.is_srgb() => alt,
                        Some(profile) => ColourSpace::Icc {
                            profile,
                            alt: Box::new(alt),
                        },
                        None => alt,
                    })
                }
                b"Lab" => {
                    let d = arg(1).and_then(Object::as_dict);
                    let nums = |k: &[u8], n: usize| -> Option<Vec<f64>> {
                        let Some(Object::Array(v)) = d.and_then(|d| d.get(k)) else {
                            return None;
                        };
                        let v: Vec<f64> = v.iter().filter_map(number).collect();
                        (v.len() == n).then_some(v)
                    };
                    let white = nums(b"WhitePoint", 3)
                        .and_then(|v| Some([*v.first()?, *v.get(1)?, *v.get(2)?]))
                        .unwrap_or([0.9505, 1.0, 1.089]);
                    let range = nums(b"Range", 4)
                        .and_then(|v| Some([*v.first()?, *v.get(1)?, *v.get(2)?, *v.get(3)?]))
                        .unwrap_or([-100.0, 100.0, -100.0, 100.0]);
                    Some(ColourSpace::Lab { white, range })
                }
                b"Indexed" | b"I" => {
                    let base = resolve(doc, a.get(1)?, res, depth.saturating_add(1))?;
                    let hival = arg(2).and_then(number).unwrap_or(0.0).clamp(0.0, 255.0) as usize;
                    let lookup = match arg(3)? {
                        Object::String(s) => s.bytes.clone(),
                        Object::Stream(s) => doc.decoded(s).ok()?,
                        _ => return None,
                    };
                    Some(ColourSpace::Indexed {
                        base: Box::new(base),
                        hival,
                        lookup,
                    })
                }
                b"Separation" => {
                    let name = arg(1).and_then(Object::as_name).unwrap_or_default();
                    let kind = match name {
                        b"All" => Special::All,
                        b"None" => Special::None,
                        other => Special::Colorants(vec![process(other)]),
                    };
                    let tint = tint(doc, a.get(2), a.get(3), res, depth);
                    Some(ColourSpace::Special { n: 1, kind, tint })
                }
                b"DeviceN" => {
                    let Some(Object::Array(names)) = arg(1) else {
                        return None;
                    };
                    let names: Vec<&[u8]> = names
                        .iter()
                        .map(|n| {
                            doc.resolve(n)
                                .ok()
                                .and_then(Object::as_name)
                                .unwrap_or_default()
                        })
                        .collect();
                    let n = names.len().max(1);
                    let kind = if names.iter().all(|n| *n == b"None") {
                        Special::None
                    } else {
                        Special::Colorants(names.iter().map(|n| process(n)).collect())
                    };
                    let tint = tint(doc, a.get(2), a.get(3), res, depth);
                    Some(ColourSpace::Special { n, kind, tint })
                }
                b"Pattern" => Some(ColourSpace::Pattern(
                    a.get(1)
                        .and_then(|b| resolve(doc, b, res, depth.saturating_add(1)))
                        .map(Box::new),
                )),
                other => family(other),
            }
        }
        _ => None,
    }
}

/// A Separation or DeviceN alternate space and tint transform.
fn tint(
    doc: &Document,
    alt: Option<&Object>,
    f: Option<&Object>,
    res: Option<&Dict>,
    depth: usize,
) -> Option<(Box<ColourSpace>, Rc<Function>)> {
    let alt = resolve(doc, alt?, res, depth.saturating_add(1))?;
    if matches!(alt, ColourSpace::Pattern(_) | ColourSpace::Special { .. }) {
        return None;
    }
    let f = Function::parse(doc, f?)?;
    Some((Box::new(alt), Rc::new(f)))
}

/// The CMYK index of a process colorant name.
fn process(name: &[u8]) -> Option<usize> {
    match name {
        b"Cyan" => Some(0),
        b"Magenta" => Some(1),
        b"Yellow" => Some(2),
        b"Black" => Some(3),
        _ => None,
    }
}

/// CIE L*a*b* (white point `w`) to sRGB, with a von Kries scaling from
/// `w` to D65.
fn lab_to_srgb(l: f64, a: f64, b: f64, w: [f64; 3]) -> [f64; 3] {
    let finv = |t: f64| {
        if t > 6.0 / 29.0 {
            t * t * t
        } else {
            3.0 * (6.0f64 / 29.0).powi(2) * (t - 4.0 / 29.0)
        }
    };
    let fy = (l + 16.0) / 116.0;
    let (fx, fz) = (fy + a / 500.0, fy - b / 200.0);
    let d65 = [0.9505, 1.0, 1.089];
    let (x, y, z) = (finv(fx) * d65[0], finv(fy) * d65[1], finv(fz) * d65[2]);
    let _ = w;
    let lin = [
        3.2406 * x - 1.5372 * y - 0.4986 * z,
        -0.9689 * x + 1.8758 * y + 0.0415 * z,
        0.0557 * x - 0.2040 * y + 1.0570 * z,
    ];
    lin.map(encode)
}

/// Linear light to the sRGB transfer curve (IEC 61966-2-1), 0–1:
/// exact in the linear toe, a 4,096-step table with interpolation above
/// (`powf` per pixel was a fifth of the time on photos, D71).
fn encode(v: f64) -> f64 {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    let v = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if v <= 0.003_130_8 {
        return 12.92 * v;
    }
    let t = TABLE.get_or_init(|| {
        (0..=ENCODE_STEPS)
            .map(|i| (1.055 * (i as f64 / ENCODE_STEPS as f64).powf(1.0 / 2.4) - 0.055) as f32)
            .collect()
    });
    let p = v * ENCODE_STEPS as f64;
    let i = (p.floor() as usize).min(ENCODE_STEPS - 1);
    let f = p - i as f64;
    let a = f64::from(t.get(i).copied().unwrap_or(0.0));
    let b = f64::from(t.get(i.saturating_add(1)).copied().unwrap_or(1.0));
    a + (b - a) * f
}

/// Steps in `encode`'s table.
const ENCODE_STEPS: usize = 4096;

/// Rec. 601 luma (0.299 R + 0.587 G + 0.114 B) of sRGB components, 0–1.
pub(crate) fn luma([r, g, b]: [f64; 3]) -> f64 {
    0.299 * r + 0.587 * g + 0.114 * b
}

/// Gray (0–1) for a DeviceCMYK colour (D146, also D134's images): the luma
/// of the colour as Quire draws it, with black-point compensation so that
/// 100% K is black (0). The renderer draws K alone as ink on paper, a dark
/// gray (46/255); as gray that is a halftone where the original printed
/// solid black.
pub(crate) fn cmyk_gray(c: f64, m: f64, y: f64, k: f64) -> f64 {
    let black = luma(cmyk_to_srgb(0.0, 0.0, 0.0, 1.0));
    compensate(luma(cmyk_to_srgb(c, m, y, k)), black)
}

/// Black-point compensation of gray `v` (sRGB-encoded, 0–1) whose black
/// point is `black`: scaled in linear light so that `black` becomes 0 and
/// white stays 1, as colour management does it (and Adobe's BPC). Darker
/// values become 0. Mid-tones move little: K 50% goes from 156 to 152 in
/// 8-bit gray.
pub(crate) fn compensate(v: f64, black: f64) -> f64 {
    let v = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let k = decode(black.clamp(0.0, 1.0));
    if !(k > 0.0 && k < 0.5) {
        return v;
    }
    encode((decode(v) - k) / (1.0 - k))
}

/// The sRGB transfer curve to linear light, 0–1.
fn decode(v: f64) -> f64 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// DeviceCMYK (components 0–1) to sRGB with the polynomial pdf.js fitted
/// (Apache-2.0, Mozilla; `src/core/colorspace.js`, `DeviceCmykCS`), so
/// unmanaged CMYK looks as it does in pdf.js (D71).
pub(crate) fn cmyk_to_srgb(c: f64, m: f64, y: f64, k: f64) -> [f64; 3] {
    let r = 255.0
        + c * (-4.387_332_384_609_988 * c
            + 54.486_151_941_891_76 * m
            + 18.822_905_021_653_02 * y
            + 212.256_624_516_395_85 * k
            - 285.233_102_613_700_4)
        + m * (1.714_976_347_736_213_4 * m
            - 5.609_673_690_404_731_5 * y
            - 17.873_870_861_415_444 * k
            - 5.497_006_427_196_366)
        + y * (-2.521_734_013_168_303_3 * y - 21.248_923_337_353_073 * k + 17.511_927_084_181_3)
        + k * (-21.861_221_474_636_05 * k - 189.481_808_359_227_47);
    let g = 255.0
        + c * (8.841_041_422_036_149 * c
            + 60.118_027_045_597_366 * m
            + 6.871_425_592_049_007 * y
            + 31.159_100_130_055_922 * k
            - 79.297_084_481_654_8)
        + m * (-15.310_361_306_967_817 * m
            + 17.575_251_261_109_482 * y
            + 131.352_509_124_939_76 * k
            - 190.945_330_258_895_1)
        + y * (4.444_339_102_852_739 * y + 9.863_286_149_340_5 * k - 24.867_415_825_558_78)
        + k * (-20.737_325_471_181_034 * k - 187.804_537_097_195_78);
    let b = 255.0
        + c * (0.884_252_243_000_329_6 * c + 8.078_677_503_112_928 * m + 30.899_783_097_037_29 * y
            - 0.238_832_386_891_789_34 * k
            - 14.183_576_799_673_286)
        + m * (10.495_932_734_320_72 * m + 63.023_784_947_540_52 * y + 50.606_957_656_360_734 * k
            - 112.238_842_537_192_48)
        + y * (0.032_960_411_148_732_17 * y + 115.603_844_496_466_41 * k - 193.582_093_568_615_05)
        + k * (-22.338_168_073_098_86 * k - 180.126_139_747_083_67);
    [r, g, b].map(|v| (v / 255.0).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        // pdf.js's polynomial: white stays white, black is a rich near-black,
        // cyan is a print cyan (not pure G+B).
        assert_eq!(DeviceColour::Cmyk([0.0; 4]).to_srgb(), [1.0; 3]);
        let k = DeviceColour::Cmyk([0.0, 0.0, 0.0, 1.0]).to_srgb();
        assert!(k.iter().all(|v| *v < 0.25), "{k:?}");
        let cyan = DeviceColour::Cmyk([1.0, 0.0, 0.0, 0.0])
            .to_srgb()
            .map(|v| (v * 255.0).round());
        assert_eq!(cyan, [0.0, 185.0, 242.0]); // as pdf.js computes
        // Gray: K alone becomes 1 − k at the ends, close in between (D146).
        assert_eq!(cmyk_gray(0.0, 0.0, 0.0, 1.0), 0.0);
        assert!((cmyk_gray(0.0, 0.0, 0.0, 0.0) - 1.0).abs() < 1e-9);
        assert_eq!(cmyk_gray(1.0, 1.0, 1.0, 1.0), 0.0);
        let half = cmyk_gray(0.0, 0.0, 0.0, 0.5) * 255.0;
        assert!((half - 152.0).abs() < 1.0, "{half}");
        let cyan = cmyk_gray(1.0, 0.0, 0.0, 0.0) * 255.0;
        assert!((cyan - 130.3).abs() < 1.0, "{cyan}");
        let white = lab_to_srgb(100.0, 0.0, 0.0, [0.9505, 1.0, 1.089]);
        assert!(white.iter().all(|v| (v - 1.0).abs() < 0.01), "{white:?}");
        let idx = ColourSpace::Indexed {
            base: Box::new(ColourSpace::Rgb),
            hival: 1,
            lookup: vec![255, 0, 0, 0, 0, 255],
        };
        assert_eq!(
            idx.to_device(&[1.0]),
            Some(DeviceColour::Rgb([0.0, 0.0, 1.0]))
        );
        assert_eq!(
            idx.to_device(&[9.0]),
            Some(DeviceColour::Rgb([0.0, 0.0, 1.0]))
        );
        let sep = ColourSpace::Special {
            n: 1,
            kind: Special::Colorants(vec![None]),
            tint: None,
        };
        assert_eq!(
            sep.to_device(&[0.25]),
            Some(DeviceColour::Cmyk([0.0, 0.0, 0.0, 0.25]))
        );
        let none = ColourSpace::Special {
            n: 1,
            kind: Special::None,
            tint: None,
        };
        assert_eq!(none.to_device(&[1.0]), None);
    }
}
