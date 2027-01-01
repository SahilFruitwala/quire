//! The fonts of a document, under the names Word will have them by.
//!
//! A font the reader's computer is unlikely to have is replaced by Word
//! with one of other widths, and the lines then break elsewhere. So such a
//! font is replaced here, by Arial, Times New Roman or Courier New, and its
//! runs are squeezed or stretched until they are as wide as they were.

use std::collections::HashMap;
use std::sync::Arc;

use crate::font::FontStyle;
use crate::std14::{FONTS, Std14};
use crate::text::{TextChar, TextFont};
use crate::textdraw::std_width;

use super::super::model::Font;

/// Most fonts a document gets.
const MAX_FONTS: usize = 500;
/// Characters a font needs before its widths say anything; or, for a font
/// of a title or two, different ones.
const ENOUGH: u32 = 20;
const ENOUGH_DIFFERENT: usize = 5;
/// Different letters of one advance that show a font to be monospaced.
const MONO_LETTERS: usize = 10;

/// The fonts that come with Windows, Office or macOS, sorted.
const KEPT: [&str; 56] = [
    "Angsana New",
    "Arial",
    "Arial Black",
    "Arial Narrow",
    "Arial Unicode MS",
    "Batang",
    "Book Antiqua",
    "Bookman Old Style",
    "Calibri",
    "Calibri Light",
    "Cambria",
    "Cambria Math",
    "Candara",
    "Century",
    "Century Gothic",
    "Century Schoolbook",
    "Comic Sans MS",
    "Consolas",
    "Constantia",
    "Corbel",
    "Cordia New",
    "Courier New",
    "Ebrima",
    "Franklin Gothic",
    "Garamond",
    "Georgia",
    "Gill Sans MT",
    "Gulim",
    "Impact",
    "Leelawadee",
    "Lucida Console",
    "Lucida Sans Unicode",
    "MS Gothic",
    "MS Mincho",
    "Malgun Gothic",
    "Mangal",
    "Meiryo",
    "Microsoft YaHei",
    "MingLiU",
    "Nirmala UI",
    "PMingLiU",
    "Palatino Linotype",
    "Segoe UI",
    "SimHei",
    "SimSun",
    "Symbol",
    "TH Sarabun New",
    "Tahoma",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
    "Webdings",
    "Wingdings",
    "Wingdings 2",
    "Wingdings 3",
    "Yu Gothic",
];

/// Names that mean one of the fonts above.
const ALIASES: [(&str, &str); 8] = [
    ("Helvetica", "Arial"),
    ("Times", "Times New Roman"),
    ("TimesRoman", "Times New Roman"),
    ("TimesNewRoman", "Times New Roman"),
    ("NimbusRomNo9L", "Times New Roman"),
    ("Courier", "Courier New"),
    ("GillSans", "Gill Sans MT"),
    ("Palatino", "Palatino Linotype"),
];

/// Words that say how a face looks, not which family it is of. The last two
/// count only after a hyphen: "Times New Roman" is a family.
const STYLES: [&str; 11] = [
    "BoldItalic",
    "BoldOblique",
    "BoldIt",
    "SemiBold",
    "DemiBold",
    "Bold",
    "Italic",
    "Oblique",
    "Regular",
    "-Roman",
    "-Medi",
];

/// A font of a page, as the document knows it. `font` counts the faces of the
/// PDF until [`Fonts::finish`] says which font of the document each is.
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::docx) struct Face {
    pub font: usize,
    pub bold: bool,
    pub italic: bool,
}

/// What a face of the PDF turns into.
struct Source {
    font: Font,
    /// The metrics of the font that stands in, when one of the three does.
    stand_in: Option<&'static Std14>,
    /// The widths of the characters seen, as they are and as the stand-in
    /// has them.
    real: f64,
    standard: f64,
    known: u32,
    /// The first different letters seen and their advances, in ems.
    letters: Vec<(char, f64)>,
    /// The PDF says the font is monospaced, and nothing but the advances
    /// can bear that out: some such flags are wrong.
    flagged: bool,
}

#[derive(Default)]
pub(in crate::docx) struct Fonts {
    /// Keep every font's own name.
    pub keep: bool,
    sources: Vec<Source>,
    ids: HashMap<(Arc<str>, bool, bool, bool, bool), usize>,
}

impl Fonts {
    pub fn face(&mut self, font: &TextFont) -> Face {
        let style = font.style;
        let plain = FontStyle {
            mono: false,
            ..style
        };
        let named = family(&font.name, plain, self.keep);
        let key = (
            Arc::clone(&font.name),
            style.bold,
            style.italic,
            style.mono,
            style.serif,
        );
        let id = self.ids.get(&key).copied().unwrap_or_else(|| {
            if self.sources.len() >= MAX_FONTS {
                return 0;
            }
            let id = self.sources.len();
            let stand_in = stand_in(&named).filter(|_| !self.keep);
            let flagged = style.mono && stand_in.is_some() && named.name != "Courier New";
            let (serif, mono) = match named.name.as_str() {
                "Arial" => (false, false),
                "Times New Roman" => (true, false),
                "Courier New" => (false, true),
                _ => (style.serif, style.mono),
            };
            self.sources.push(Source {
                font: Font {
                    name: named.name.clone(),
                    serif,
                    mono,
                },
                stand_in,
                real: 0.0,
                standard: 0.0,
                known: 0,
                letters: Vec::new(),
                flagged,
            });
            self.ids.insert(key, id);
            id
        });
        Face {
            font: id,
            bold: named.bold,
            italic: named.italic,
        }
    }

    /// Take note of how wide a word of `face` is: its characters from the
    /// first to the last, so that tracking and kerning count, and spaces,
    /// which justifying stretches, don't.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub fn measure(&mut self, face: Face, word: &[TextChar]) {
        let Some(source) = self.sources.get_mut(face.font) else {
            return;
        };
        let Some(metrics) = source.stand_in else {
            return;
        };
        let (Some(first), Some(last)) = (word.first(), word.last()) else {
            return;
        };
        let mut standard = 0.0;
        for c in word {
            let seen = source.letters.len() >= MONO_LETTERS
                || source.letters.iter().any(|(l, _)| *l == c.c);
            if !seen && c.c.is_alphabetic() && c.size > 0.0 {
                let [from, to, ..] = c.quad;
                let advance = (to.0 - from.0).hypot(to.1 - from.1) / c.size;
                source.letters.push((c.c, advance));
            }
            let code = match c.c {
                ' '..='~' | '\u{a0}'..='\u{ff}' => u8::try_from(u32::from(c.c)).ok(),
                _ => match crate::fill::win_ansi(c.c.encode_utf8(&mut [0; 4])) {
                    (bytes, true) => bytes.first().copied(),
                    _ => None,
                },
            };
            let width = code.map_or(0.0, |code| std_width(metrics, code) * c.size / 1000.0);
            // A word with a character of unknown width says nothing.
            if width <= 0.0 {
                return;
            }
            standard += width;
        }
        let ([from, ..], [_, to, ..]) = (first.quad, last.quad);
        let real = (to.0 - from.0).hypot(to.1 - from.1);
        if standard.is_finite() && real > 0.0 && real < 3.0 * standard {
            source.real += real;
            source.standard += standard;
            let letters = u32::try_from(word.len()).unwrap_or(u32::MAX);
            source.known = source.known.saturating_add(letters);
        }
    }

    /// The fonts of the document, and for each face the index of its font and
    /// how much its characters are scaled.
    pub fn finish(self) -> (Vec<Font>, Vec<(usize, f64)>) {
        let mut fonts: Vec<Font> = Vec::new();
        let mut names: HashMap<String, usize> = HashMap::new();
        let map = self
            .sources
            .into_iter()
            .map(|mut source| {
                let scale = match monospaced(&source) {
                    Some(advance) => {
                        "Courier New".clone_into(&mut source.font.name);
                        (source.font.serif, source.font.mono) = (false, true);
                        // Every letter of Courier New is 0.6 em wide.
                        within_limits(advance / 0.6)
                    }
                    None => scale(&source),
                };
                let id = *names.entry(source.font.name.clone()).or_insert_with(|| {
                    fonts.push(source.font);
                    fonts.len().saturating_sub(1)
                });
                (id, scale)
            })
            .collect();
        (fonts, map)
    }
}

/// The ratio of the real widths to the stand-in's, to a whole percent; 1 when
/// it is close or can't be told.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn scale(source: &Source) -> f64 {
    if source.known < ENOUGH && source.letters.len() < ENOUGH_DIFFERENT {
        return 1.0;
    }
    within_limits(source.real / source.standard)
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn within_limits(ratio: f64) -> f64 {
    if (ratio - 1.0).abs() <= 0.02 || !ratio.is_finite() {
        return 1.0;
    }
    ((ratio * 100.0).round() / 100.0).clamp(0.5, 1.5)
}

/// The one advance of a font flagged as monospaced, when its letters bear
/// that out.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn monospaced(source: &Source) -> Option<f64> {
    let &(_, first) = source.letters.first()?;
    let even = source.letters.len() >= MONO_LETTERS
        && first > 0.0
        && source
            .letters
            .iter()
            .all(|(_, a)| (a - first).abs() <= 0.02 * first);
    (source.flagged && even).then_some(first)
}

/// The standard font with the widths of what stands in.
fn stand_in(named: &Named) -> Option<&'static Std14> {
    let styles = match named.name.as_str() {
        "Arial" => [
            "Helvetica",
            "Helvetica-Bold",
            "Helvetica-Oblique",
            "Helvetica-BoldOblique",
        ],
        "Times New Roman" => [
            "Times-Roman",
            "Times-Bold",
            "Times-Italic",
            "Times-BoldItalic",
        ],
        "Courier New" => [
            "Courier",
            "Courier-Bold",
            "Courier-Oblique",
            "Courier-BoldOblique",
        ],
        _ => return None,
    };
    let at = usize::from(named.bold) | (usize::from(named.italic) << 1);
    let name = styles.get(at)?;
    FONTS.iter().find(|f| f.name == *name)
}

/// The family of a PDF font, and whether the face is bold and italic.
#[derive(Debug, PartialEq, Eq)]
struct Named {
    name: String,
    bold: bool,
    italic: bool,
}

/// Lower case, without spaces, hyphens and underscores.
fn squash(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .take(64)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn family(name: &str, style: FontStyle, keep: bool) -> Named {
    let name = name
        .split_once('+')
        .filter(|(tag, _)| tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()))
        .map_or(name, |(_, n)| n);
    let base = stem(name);
    let squashed = squash(base);
    let known = ALIASES
        .iter()
        .find(|(from, _)| from.eq_ignore_ascii_case(&squashed))
        .map(|(_, to)| *to)
        .or_else(|| KEPT.iter().find(|k| squash(k) == squashed).copied());
    let family = match known {
        Some(known) => known.to_owned(),
        None if maths(base) => "Cambria Math".to_owned(),
        None if keep && !base.is_empty() => split_words(base),
        None => generic(base, style).to_owned(),
    };
    let lower = name.to_ascii_lowercase();
    let bold = style.bold
        || (family != "Arial Black"
            && ["bold", "black", "heavy", "demi"]
                .iter()
                .any(|w| lower.contains(w)))
        || split_words(name).split(' ').any(|w| {
            ["bd", "hvy", "blk"]
                .iter()
                .any(|short| w.eq_ignore_ascii_case(short))
        })
        || lower.ends_with("-medi")
        || ["cmbx", "sfbx", "cmb1", "cmmib"]
            .iter()
            .any(|p| lower.starts_with(p));
    let italic = style.italic
        || ["italic", "oblique", "reguital", "mediital"]
            .iter()
            .any(|w| lower.contains(w))
        || ["-it", ",it", "boldit", "-obl"]
            .iter()
            .any(|w| lower.ends_with(w))
        || ["cmti", "cmsl", "cmmi", "cmbxti", "cmbxsl", "sfti", "sfsl"]
            .iter()
            .any(|p| lower.starts_with(p));
    Named {
        name: family,
        bold,
        italic,
    }
}

/// Courier New, Times New Roman or Arial, by the flags and the name.
fn generic(base: &str, style: FontStyle) -> &'static str {
    let name = squash(base);
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    let starts = |words: &[&str]| words.iter().any(|w| name.starts_with(w));
    if style.mono || has(&["mono", "courier", "consol", "typewriter"]) || starts(&["cmtt", "sftt"])
    {
        "Courier New"
    } else if has(&["sans", "helvetic", "arial", "gothic", "grotesk", "heros"])
        || starts(&["cmss", "sfss", "sfsx"])
    {
        "Arial"
    } else if style.serif
        || has(&[
            "roman",
            "times",
            "serif",
            "minion",
            "garamond",
            "caslon",
            "baskerville",
            "bodoni",
            "palatino",
            "pagella",
            "termes",
            "charter",
            "schoolbook",
            "antiqua",
            "libertin",
            "stix",
        ])
        || starts(&["cm", "sf", "lm"]) && base.ends_with(|c: char| c.is_ascii_digit())
    {
        "Times New Roman"
    } else {
        "Arial"
    }
}

/// TeX's fonts of mathematics, told by the start of their names.
fn maths(base: &str) -> bool {
    ["CMMI", "CMSY", "CMEX", "MSAM", "MSBM"].iter().any(|p| {
        base.strip_prefix(p)
            .is_some_and(|size| !size.is_empty() && size.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// The name without what follows a comma or a style word, and without the
/// "PS" and "MT" of PostScript names.
fn stem(name: &str) -> &str {
    let mut base = name.split(',').next().unwrap_or_default();
    loop {
        let before = base;
        for end in ["PSMT", "MT", "PS"] {
            base = base
                .strip_suffix(end)
                .filter(|b| b.len() > 1)
                .unwrap_or(base);
        }
        for word in STYLES {
            if let Some(rest) = base.strip_suffix(word)
                && rest.len() > 1
            {
                base = rest;
            }
        }
        base = base.trim_end_matches(['-', '_', ' ']);
        if base == before {
            return base;
        }
    }
}

/// "OpenSans" as "Open Sans".
fn split_words(name: &str) -> String {
    let mut out = String::with_capacity(name.len().saturating_add(4));
    let mut chars = name.chars().take(64).peekable();
    let mut last: Option<char> = None;
    while let Some(c) = chars.next() {
        let c = if c == '_' || c == '-' { ' ' } else { c };
        let starts_word = c.is_uppercase()
            && last.is_some_and(|l| {
                l.is_lowercase()
                    || (l.is_uppercase() && chars.peek().is_some_and(|n| n.is_lowercase()))
            });
        if starts_word {
            out.push(' ');
        }
        if !(c == ' ' && out.ends_with(' ')) {
            out.push(c);
        }
        last = Some(c);
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families() {
        let plain = FontStyle::default();
        for (name, want, bold, italic) in [
            (
                "ABCDEF+TimesNewRomanPS-BoldItalicMT",
                "Times New Roman",
                true,
                true,
            ),
            ("ArialMT", "Arial", false, false),
            ("Arial,Bold", "Arial", true, false),
            ("ArialNarrow-Bold", "Arial Narrow", true, false),
            ("Arial-Black", "Arial Black", false, false),
            ("Helvetica-Oblique", "Arial", false, true),
            ("Times-Roman", "Times New Roman", false, false),
            ("CourierNewPSMT", "Courier New", false, false),
            ("SegoeUI-Bold", "Segoe UI", true, false),
            ("MSGothic", "MS Gothic", false, false),
            ("OpenSans-Semibold", "Arial", true, false),
            ("NimbusRomNo9L-Medi", "Times New Roman", true, false),
            ("MinionPro-It", "Times New Roman", false, true),
            ("CMR10", "Times New Roman", false, false),
            ("CMBX12", "Times New Roman", true, false),
            ("CMSS10", "Arial", false, false),
            ("CMTT10", "Courier New", false, false),
            ("CMMI12", "Cambria Math", false, true),
            ("LMRoman10-Bold", "Times New Roman", true, false),
            ("SFTI1000", "Times New Roman", false, true),
            ("Roboto-Light", "Arial", false, false),
            ("Univers-BlkCn", "Arial", true, false),
            ("FuturaBd", "Arial", true, false),
            ("", "Arial", false, false),
        ] {
            let want = Named {
                name: want.to_owned(),
                bold,
                italic,
            };
            assert_eq!(family(name, plain, false), want, "{name}");
        }
        assert_eq!(family("OpenSans-Regular", plain, true).name, "Open Sans");
        assert_eq!(family("CMR10", plain, true).name, "CMR10");
    }

    fn font(name: &str) -> TextFont {
        TextFont {
            name: name.into(),
            style: FontStyle::default(),
        }
    }

    /// A character `width` points wide at size 10.
    fn wide(c: char, width: f64) -> TextChar {
        TextChar {
            c,
            quad: [(0.0, 0.0), (width, 0.0), (width, 10.0), (0.0, 10.0)],
            origin: (0.0, 0.0),
            size: 10.0,
            font: 0,
            colour: 0,
            synthetic: false,
        }
    }

    #[test]
    fn a_stand_in_is_scaled_to_the_widths_of_the_font() {
        let mut fonts = Fonts::default();
        let narrow = fonts.face(&font("Roboto"));
        let same = fonts.face(&font("Helvetica"));
        let few = fonts.face(&font("Lato"));
        let kept = fonts.face(&font("Calibri"));
        for i in 0..30 {
            // Helvetica's "a" is 5.56 points wide at size 10.
            fonts.measure(narrow, &[wide('a', 5.0)]);
            fonts.measure(same, &[wide('a', 5.6)]);
            fonts.measure(kept, &[wide('a', 3.0)]);
            if i < 19 {
                fonts.measure(few, &[wide('a', 3.0)]);
            }
        }
        let (fonts, map) = fonts.finish();
        let names: Vec<&str> = fonts.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Arial", "Calibri"]);
        assert_eq!(map, [(0, 0.9), (0, 1.0), (0, 1.0), (1, 1.0)]);
    }

    #[test]
    fn a_monospaced_flag_needs_letters_of_one_advance() {
        let mut fonts = Fonts::default();
        let flagged = |name: &str| TextFont {
            name: name.into(),
            style: FontStyle {
                mono: true,
                ..FontStyle::default()
            },
        };
        let even = fonts.face(&flagged("Typeface"));
        let uneven = fonts.face(&flagged("Slab"));
        for (i, c) in ('a'..='l').enumerate() {
            fonts.measure(even, &[wide(c, 6.0)]);
            let width = if i % 2 == 0 { 5.0 } else { 7.0 };
            fonts.measure(uneven, &[wide(c, width)]);
        }
        let (fonts, map) = fonts.finish();
        let name = |face: &Face| {
            map.get(face.font)
                .and_then(|(id, _)| fonts.get(*id))
                .map(|f| f.name.as_str())
        };
        assert_eq!(name(&even), Some("Courier New"));
        assert_eq!(name(&uneven), Some("Arial"));
    }

    #[test]
    fn kept_names_are_kept_and_not_scaled() {
        let mut fonts = Fonts {
            keep: true,
            ..Fonts::default()
        };
        let face = fonts.face(&font("Roboto"));
        for _ in 0..30 {
            fonts.measure(face, &[wide('a', 3.0)]);
        }
        let (fonts, map) = fonts.finish();
        assert_eq!(fonts.first().map(|f| f.name.as_str()), Some("Roboto"));
        assert_eq!(map, [(0, 1.0)]);
    }
}
