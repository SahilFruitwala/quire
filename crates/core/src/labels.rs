//! Page labels (#131, D102): the catalog's `/PageLabels` number tree
//! (ISO 32000-1 §12.4.2), read as ranges and as each page's label, and
//! replaced whole.

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{decode_text, text_string};
use crate::object::{Dict, Name, Object};

/// Most letters or thousands (`M`) repeated in one label: a hostile
/// `/St` can't make a label longer than this plus its prefix.
const MAX_REPEAT: usize = 1000;

/// How a range numbers its pages (`/S`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelStyle {
    /// `D`: 1, 2, 3.
    Decimal,
    /// `R`: I, II, III.
    UpperRoman,
    /// `r`: i, ii, iii.
    LowerRoman,
    /// `A`: A … Z, AA … ZZ, AAA ….
    UpperLetters,
    /// `a`: a … z, aa … zz, aaa ….
    LowerLetters,
}

impl LabelStyle {
    const ALL: [(LabelStyle, &'static [u8]); 5] = [
        (LabelStyle::Decimal, b"D"),
        (LabelStyle::UpperRoman, b"R"),
        (LabelStyle::LowerRoman, b"r"),
        (LabelStyle::UpperLetters, b"A"),
        (LabelStyle::LowerLetters, b"a"),
    ];

    /// The style named `n` (`D`, `R`, `r`, `A`, `a`).
    pub fn from_name(n: &[u8]) -> Option<LabelStyle> {
        Self::ALL.iter().find(|(_, k)| *k == n).map(|(s, _)| *s)
    }

    /// Its name in the file.
    pub fn name(self) -> &'static str {
        match self {
            LabelStyle::Decimal => "D",
            LabelStyle::UpperRoman => "R",
            LabelStyle::LowerRoman => "r",
            LabelStyle::UpperLetters => "A",
            LabelStyle::LowerLetters => "a",
        }
    }
}

/// A run of pages labelled alike, from `start` to the next range's start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageLabelRange {
    /// First page of the range, 0-based.
    pub start: usize,
    /// Numbering; `None` labels the pages with the prefix alone.
    pub style: Option<LabelStyle>,
    pub prefix: String,
    /// The number of the range's first page (`/St`), at least 1.
    pub first: u32,
}

impl PageLabelRange {
    /// A range from page `start` numbered 1, 2, 3 with no prefix.
    pub fn new(start: usize, style: Option<LabelStyle>) -> Self {
        PageLabelRange {
            start,
            style,
            prefix: String::new(),
            first: 1,
        }
    }

    /// The label of the `n`th page of the range (0 is its first page).
    pub fn label(&self, n: usize) -> String {
        let v = u64::from(self.first).saturating_add(n as u64);
        let mut s = self.prefix.clone();
        let Some(style) = self.style else {
            return s;
        };
        match style {
            LabelStyle::Decimal => s.push_str(&v.to_string()),
            LabelStyle::UpperRoman | LabelStyle::LowerRoman => {
                let thousands = usize::try_from(v / 1000).unwrap_or(usize::MAX);
                let mut r = "M".repeat(thousands.min(MAX_REPEAT));
                let mut rest = v % 1000;
                for (n, sym) in [
                    (900, "CM"),
                    (500, "D"),
                    (400, "CD"),
                    (100, "C"),
                    (90, "XC"),
                    (50, "L"),
                    (40, "XL"),
                    (10, "X"),
                    (9, "IX"),
                    (5, "V"),
                    (4, "IV"),
                    (1, "I"),
                ] {
                    while rest >= n {
                        r.push_str(sym);
                        rest = rest.saturating_sub(n);
                    }
                }
                if style == LabelStyle::LowerRoman {
                    r.make_ascii_lowercase();
                }
                s.push_str(&r);
            }
            LabelStyle::UpperLetters | LabelStyle::LowerLetters => {
                let base = if style == LabelStyle::UpperLetters {
                    b'A'
                } else {
                    b'a'
                };
                let k = v.saturating_sub(1);
                let c = char::from(base.saturating_add((k % 26) as u8));
                let times = usize::try_from((k / 26).saturating_add(1)).unwrap_or(usize::MAX);
                s.extend(std::iter::repeat_n(c, times.min(MAX_REPEAT)));
            }
        }
        s
    }
}

fn invalid(m: String) -> Error {
    Error::new(ErrorKind::InvalidArgument, m)
}

impl Document {
    /// The page label ranges, by start page. Entries for pages the
    /// document doesn't have are left out. Empty when there are no
    /// `/PageLabels`.
    pub fn page_label_ranges(&self) -> Vec<PageLabelRange> {
        let count = self.page_tree().map(|t| t.pages.len()).unwrap_or(0);
        let Some(root) = self
            .catalog()
            .ok()
            .and_then(|c| c.get(b"PageLabels"))
            .cloned()
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // A number tree's pairs come out in key order.
        for (k, v) in crate::merge::structure::num_tree(self, &root) {
            let Some(start) = usize::try_from(k).ok().filter(|s| *s < count) else {
                continue;
            };
            let Some(d) = self.resolve(&v).ok().and_then(Object::as_dict) else {
                continue;
            };
            let get = |key: &[u8]| self.get_key(d, key).ok();
            out.push(PageLabelRange {
                start,
                style: get(b"S")
                    .and_then(Object::as_name)
                    .and_then(LabelStyle::from_name),
                prefix: match get(b"P") {
                    Some(Object::String(p)) => decode_text(&p.bytes),
                    _ => String::new(),
                },
                first: get(b"St")
                    .and_then(Object::as_integer)
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n >= 1)
                    .unwrap_or(1),
            });
        }
        out
    }

    /// Every page's label, in page order. Without `/PageLabels` these are
    /// the page numbers ("1", "2", …); pages before the first range have
    /// an empty label, as in pdf.js.
    pub fn page_labels(&self) -> Result<Vec<String>> {
        let count = self.page_tree()?.pages.len();
        let ranges = self.page_label_ranges();
        if ranges.is_empty() {
            return Ok((1..=count).map(|n| n.to_string()).collect());
        }
        let mut out = vec![String::new(); count];
        for (i, r) in ranges.iter().enumerate() {
            let end = ranges.get(i.saturating_add(1)).map_or(count, |n| n.start);
            for (n, page) in (r.start..end).enumerate() {
                if let Some(slot) = out.get_mut(page) {
                    *slot = r.label(n);
                }
            }
        }
        Ok(out)
    }

    /// The label of page `index` (0-based), as [`Document::page_labels`]
    /// gives it.
    pub fn page_label(&self, index: usize) -> Result<String> {
        let count = self.page_tree()?.pages.len();
        if index >= count {
            return Err(invalid(format!("page {index} is out of range")));
        }
        let ranges = self.page_label_ranges();
        if ranges.is_empty() {
            return Ok(index.saturating_add(1).to_string());
        }
        Ok(ranges
            .iter()
            .rev()
            .find(|r| r.start <= index)
            .map_or_else(String::new, |r| r.label(index.saturating_sub(r.start))))
    }

    /// Replace the page labels with `ranges`; an empty list removes them.
    /// Starts must increase, begin at page 0 (§12.4.2) and name pages of
    /// the document; `first` must be at least 1.
    pub fn set_page_labels(&mut self, ranges: &[PageLabelRange]) -> Result<()> {
        let count = self.page_tree()?.pages.len();
        let mut nums = Vec::with_capacity(ranges.len().saturating_mul(2));
        let mut prev = None;
        for r in ranges {
            if prev.is_none() && r.start != 0 {
                return Err(invalid(
                    "the first page label range starts at page 0".into(),
                ));
            }
            if prev.is_some_and(|p| r.start <= p) || r.start >= count {
                return Err(invalid(format!(
                    "page label range start {} is out of order or past the last page",
                    r.start
                )));
            }
            if r.first < 1 {
                return Err(invalid("page label numbers start at 1 or more".into()));
            }
            prev = Some(r.start);
            let mut d = Dict::new();
            if let Some(s) = r.style {
                d.push_new(Name::from("S"), Object::Name(Name::from(s.name())));
            }
            if !r.prefix.is_empty() {
                d.push_new(Name::from("P"), text_string(&r.prefix));
            }
            if r.first != 1 {
                d.push_new(Name::from("St"), Object::Integer(i64::from(r.first)));
            }
            nums.push(Object::Integer(r.start as i64));
            nums.push(Object::Dict(d));
        }
        let mut cat = self.catalog()?.clone();
        if ranges.is_empty() {
            if cat.remove(b"PageLabels").is_none() {
                return Ok(());
            }
        } else {
            let mut tree = Dict::new();
            tree.push_new(Name::from("Nums"), Object::Array(nums));
            let id = self.add(Object::Dict(tree))?;
            cat.insert(Name::from("PageLabels"), Object::Ref(id));
        }
        self.set_catalog(cat);
        Ok(())
    }
}
