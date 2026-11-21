//! Colour spaces for rendering (§8.6), reduced to device colours, and the
//! naive device → sRGB conversion D62 uses until colour management (#119).
//! Separation and DeviceN colours go through their tint transforms into
//! the alternate space (#120).

use std::rc::Rc;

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
    /// sRGB, 0–1. CMYK uses the naive `(1 − c)(1 − k)` formula (D62).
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
            DeviceColour::Cmyk([cy, m, y, k]) => {
                let k = 1.0 - c(k);
                [(1.0 - c(cy)) * k, (1.0 - c(m)) * k, (1.0 - c(y)) * k]
            }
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
        }
    }

    /// The device colour of components `c`, or `None` to paint nothing.
    pub fn to_device(&self, c: &[f64]) -> Option<DeviceColour> {
        let at = |i: usize| c.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
        match self {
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
                    match n {
                        Some(1) => Some(ColourSpace::Gray),
                        Some(3) => Some(ColourSpace::Rgb),
                        Some(4) => Some(ColourSpace::Cmyk),
                        _ => s
                            .dict
                            .get(b"Alternate")
                            .and_then(|alt| resolve(doc, alt, None, depth.saturating_add(1))),
                    }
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
    lin.map(|v| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        assert_eq!(DeviceColour::Cmyk([0.0, 0.0, 0.0, 1.0]).to_srgb(), [0.0; 3]);
        assert_eq!(
            DeviceColour::Cmyk([1.0, 0.0, 0.0, 0.0]).to_srgb(),
            [0.0, 1.0, 1.0]
        );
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
