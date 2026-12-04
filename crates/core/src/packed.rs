//! Generated tables stored deflated (D70), to keep the WASM build small.
//!
//! A packed table is zlib data that inflates to a run of sections, each a
//! little-endian `u32` length and that many bytes. It is inflated once, on
//! first use, and the result lives for the rest of the program: the tables
//! are read-only and shared by every document that uses them.

/// Inflate `z` and split it into its sections. Bad data (only a broken
/// generator could make it; the tests check the real tables) gives none.
/// The inflated data is kept for the rest of the program, for tables that
/// hold on to the sections.
pub(crate) fn sections(z: &[u8]) -> Vec<&'static [u8]> {
    let (data, end) = crate::flate::inflate_capped(z, 1 << 24);
    if !matches!(end, crate::flate::End::Complete) {
        return Vec::new();
    }
    split(Box::leak(data.into_boxed_slice()))
}

/// [`sections`] for tables that copy what they need out of the sections:
/// they are passed to `f`, and the inflated data is freed after it.
pub(crate) fn with_sections<R>(z: &[u8], f: impl FnOnce(&[&[u8]]) -> R) -> R {
    let (data, end) = crate::flate::inflate_capped(z, 1 << 24);
    if !matches!(end, crate::flate::End::Complete) {
        return f(&[]);
    }
    f(&split(&data))
}

fn split(mut rest: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while let Some((len, tail)) = rest.split_first_chunk::<4>() {
        let Ok(len) = usize::try_from(u32::from_le_bytes(*len)) else {
            return Vec::new();
        };
        let Some((section, tail)) = tail.split_at_checked(len) else {
            return Vec::new();
        };
        out.push(section);
        rest = tail;
    }
    if !rest.is_empty() {
        return Vec::new();
    }
    out
}

/// A section of `\n`-separated UTF-8 strings (an empty section has none).
pub(crate) fn strings(section: Option<&'static [u8]>) -> Vec<&'static str> {
    match section.map(std::str::from_utf8) {
        Some(Ok(s)) if !s.is_empty() => s.split('\n').collect(),
        _ => Vec::new(),
    }
}

/// A section of little-endian `u16`s.
pub(crate) fn u16s(section: Option<&[u8]>) -> Vec<u16> {
    section
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect()
}

/// A section of little-endian `u32`s.
pub(crate) fn u32s(section: Option<&[u8]>) -> Vec<u32> {
    section
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::std14::{FONTS, NONE, glyph_names};

    #[test]
    fn glyph_lists_load() {
        let agl = crate::agl::agl();
        assert_eq!((agl.names.len(), agl.values.len()), (4281, 4281));
        assert!(agl.names.is_sorted());
        let i = agl.names.binary_search(&"Aacute").unwrap();
        assert_eq!(agl.values[i], 0xC1);
        let d = crate::agl::dingbats();
        assert_eq!(
            (d.names.len(), d.values.len(), d.multi.len()),
            (201, 201, 0)
        );
        assert_eq!(crate::agl::cff_standard(0), Some(".notdef"));
        assert_eq!(crate::agl::cff_standard(390), Some("Semibold"));
        assert_eq!(crate::agl::cff_standard(391), None);
    }

    #[test]
    fn std14_loads() {
        let names = glyph_names();
        assert_eq!(names.len(), 653);
        assert!(names.is_sorted());
        let courier = &FONTS[0];
        assert_eq!(courier.name, "Courier");
        assert!(courier.widths().iter().all(|&(_, w)| w == 600));
        let helv = FONTS.iter().find(|f| f.name == "Helvetica").unwrap();
        let a = u16::try_from(names.binary_search(&"A").unwrap()).unwrap();
        let w = helv.widths().binary_search_by_key(&a, |p| p.0).unwrap();
        assert_eq!(helv.widths()[w].1, 667);
        for f in &FONTS {
            assert!(!f.widths().is_empty(), "{}", f.name);
            assert!(f.builtin().iter().any(|&g| g != NONE), "{}", f.name);
        }
    }
}
