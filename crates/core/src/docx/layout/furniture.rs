//! Headers and footers (step 13): rows at the pages' edges that repeat
//! from page to page are taken out of the text; the others go back into it.

use std::collections::HashMap;

use super::super::model::{Inline, NumberFormat, Paragraph};
use super::flow::{Col, Item, Zone};
use super::lists::keep_marker;
use super::page::{Edge, Page};

/// A header or footer of one page.
#[derive(Debug, Default)]
pub(super) struct Running {
    pub paragraphs: Vec<Paragraph>,
    /// What tells it from another page's, page numbers aside.
    pub sign: String,
    /// How far from the page's edge it stands.
    pub at: Option<f64>,
}

#[derive(Debug, Default)]
pub(super) struct Furnished {
    pub head: Running,
    pub foot: Running,
    /// The number printed on the page less its place in the document, and
    /// how it is written.
    pub number: Option<(i64, NumberFormat)>,
}

/// A number in a text: where it is, its value and how it is written.
struct Number {
    from: usize,
    to: usize,
    value: i64,
    format: NumberFormat,
}

fn roman(text: &str) -> Option<i64> {
    let value = |c: char| match c.to_ascii_lowercase() {
        'i' => Some(1),
        'v' => Some(5),
        'x' => Some(10),
        'l' => Some(50),
        'c' => Some(100),
        _ => None,
    };
    let lower = text.chars().all(|c| c.is_ascii_lowercase());
    let upper = text.chars().all(|c| c.is_ascii_uppercase());
    if text.is_empty() || text.len() > 7 || !(lower || upper) {
        return None;
    }
    let mut total: i64 = 0;
    let mut high = 0i64;
    for c in text.chars().rev() {
        let v = value(c)?;
        total = total.saturating_add(if v < high { v.saturating_neg() } else { v });
        high = high.max(v);
    }
    (total > 0).then_some(total)
}

/// The digit runs of `text`, and its words that are roman numerals.
fn numbers(text: &str) -> Vec<Number> {
    let mut out = Vec::new();
    let mut from = None;
    let mut digits = false;
    let ends = text.char_indices().chain([(text.len(), ' ')]);
    for (i, c) in ends {
        let kind = if c.is_ascii_digit() {
            Some(true)
        } else if c.is_alphabetic() {
            Some(false)
        } else {
            None
        };
        if let Some(start) = from
            && kind != Some(digits)
        {
            let word = text.get(start..i).unwrap_or_default();
            let found = if digits {
                word.parse().ok().map(|v| (v, NumberFormat::Decimal))
            } else {
                roman(word).map(|v| {
                    let upper = word.starts_with(|c: char| c.is_uppercase());
                    let format = if upper {
                        NumberFormat::UpperRoman
                    } else {
                        NumberFormat::LowerRoman
                    };
                    (v, format)
                })
            };
            if let Some((value, format)) = found
                && out.len() < 8
            {
                out.push(Number {
                    from: start,
                    to: i,
                    value,
                    format,
                });
            }
            from = None;
        }
        if from.is_none()
            && let Some(kind) = kind
        {
            from = Some(i);
            digits = kind;
        }
    }
    out
}

fn text_of(p: &Paragraph) -> String {
    p.content
        .iter()
        .map(|i| match i {
            Inline::Text { text, .. } => text.as_str(),
            _ => "\t",
        })
        .collect()
}

/// The text with each number as `#`, and the numbers.
fn key_of(text: &str) -> (String, Vec<(i64, NumberFormat)>) {
    let mut key = String::new();
    let mut values = Vec::new();
    let mut done = 0;
    for n in numbers(text) {
        key.push_str(text.get(done..n.from).unwrap_or_default());
        key.push('#');
        values.push((n.value, n.format));
        done = n.to;
    }
    key.push_str(text.get(done..).unwrap_or_default());
    (key, values)
}

/// [`key_of`] a paragraph, run by run.
fn key(p: &Paragraph) -> (String, Vec<(i64, NumberFormat)>) {
    let mut key = String::new();
    let mut values = Vec::new();
    for inline in &p.content {
        let Inline::Text { text, .. } = inline else {
            key.push('\t');
            continue;
        };
        let (run, numbered) = key_of(text);
        key.push_str(&run);
        values.extend(numbered);
    }
    (key, values)
}

/// Make page number fields of the numbers that `which` picks.
fn number_fields(p: &mut Paragraph, which: &[bool]) {
    let mut seen = 0usize;
    let mut content = Vec::with_capacity(p.content.len());
    for inline in std::mem::take(&mut p.content) {
        let Inline::Text { text, style, link } = inline else {
            content.push(inline);
            continue;
        };
        let part = |s: Option<&str>| {
            s.filter(|s| !s.is_empty()).map(|s| Inline::Text {
                text: s.to_owned(),
                style,
                link: link.clone(),
            })
        };
        let mut done = 0;
        for n in numbers(&text) {
            if which.get(seen) == Some(&true) {
                content.extend(part(text.get(done..n.from)));
                content.push(Inline::PageNumber(style));
                done = n.to;
            }
            seen = seen.saturating_add(1);
        }
        content.extend(part(text.get(done..)));
    }
    p.content = content;
}

/// Page, place in its list, and the numbers there.
type Seen = (usize, usize, Vec<(i64, NumberFormat)>);

/// The places of rows with the same words.
struct Cluster {
    /// Distance from the page's edge, and the ends across.
    place: (f64, f64, f64),
    rows: Vec<Seen>,
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn place(edge: &Edge, page: &Page, foot: bool) -> (f64, f64, f64) {
    let from_edge = if foot {
        page.height - edge.base
    } else {
        edge.base
    };
    (from_edge, edge.x0, page.width - edge.x1)
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn same_place(a: (f64, f64, f64), b: (f64, f64, f64)) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() <= 3.0;
    // At the same place, or mirrored as on facing pages.
    near(a.0, b.0) && (near(a.1, b.1) || near(a.2, b.2) || near(a.1, b.2) || near(a.2, b.1))
}

/// Which of the numbers of a cluster's rows go up with the pages, and by
/// what they differ from the page's place.
fn counting(cluster: &Cluster) -> (Vec<bool>, Option<(i64, NumberFormat)>) {
    let count = cluster.rows.iter().map(|r| r.2.len()).max().unwrap_or(0);
    let mut which = vec![false; count];
    let mut number = None;
    for (k, w) in which.iter_mut().enumerate() {
        let mut offsets: HashMap<i64, (usize, NumberFormat)> = HashMap::new();
        for (page, _, values) in &cluster.rows {
            if let Some(&(value, format)) = values.get(k) {
                let offset = value.saturating_sub(i64::try_from(*page).unwrap_or(0));
                let seen: &mut (usize, NumberFormat) = offsets.entry(offset).or_insert((0, format));
                seen.0 = seen.0.saturating_add(1);
            }
        }
        let best = offsets
            .into_iter()
            .max_by_key(|&(offset, (n, _))| (n, std::cmp::Reverse(offset)));
        if let Some((offset, (n, format))) = best
            && n >= 2
            && n.saturating_mul(5) >= cluster.rows.len().saturating_mul(3)
            && number.is_none()
        {
            *w = true;
            number = Some((offset, format));
        }
    }
    (which, number)
}

/// The rows that repeat: on three pages at least, and on 40% of those from
/// the first to the last of them.
fn repeated(pages: &[Page], foot: bool) -> Vec<Cluster> {
    let mut keys: HashMap<String, Vec<Cluster>> = HashMap::new();
    for (p, page) in pages.iter().enumerate() {
        let edges = if foot { &page.foot } else { &page.head };
        for (i, edge) in edges.iter().enumerate() {
            let (mut key, mut values) = key(&edge.para.p);
            if let Some(marker) = &edge.para.marker {
                let (before, numbered) = key_of(&marker.text);
                key.insert_str(0, &before);
                values.splice(0..0, numbered);
            }
            let at = place(edge, page, foot);
            let clusters = keys.entry(key).or_default();
            let row = (p, i, values);
            match clusters.iter_mut().find(|c| same_place(c.place, at)) {
                Some(c) => c.rows.push(row),
                None => {
                    if clusters.len() < 16 {
                        clusters.push(Cluster {
                            place: at,
                            rows: vec![row],
                        });
                    }
                }
            }
        }
    }
    keys.into_values()
        .flatten()
        .filter(|c| {
            let first = c.rows.first().map_or(0, |r| r.0);
            let last = c.rows.last().map_or(0, |r| r.0);
            let run = last.saturating_sub(first).saturating_add(1);
            c.rows.len() >= 3 && c.rows.len().saturating_mul(5) >= run.saturating_mul(2)
        })
        .collect()
}

/// Put rows that are no header or footer back into the text.
fn put_back(page: &mut Page, edges: Vec<Edge>, foot: bool) {
    if edges.is_empty() {
        return;
    }
    let items = edges.into_iter().map(|e| Item::Para(Box::new(e.para)));
    let zone = if foot {
        page.zones.last_mut()
    } else {
        page.zones.first_mut()
    };
    match zone {
        Some(Zone { columns }) if columns.len() == 1 => {
            if let Some(c) = columns.first_mut() {
                if foot {
                    c.items.extend(items);
                } else {
                    c.items.splice(0..0, items);
                }
            }
        }
        _ => {
            let new = Zone {
                columns: vec![Col {
                    left: page.left,
                    right: page.right,
                    items: items.collect(),
                }],
            };
            if foot {
                page.zones.push(new);
            } else {
                page.zones.insert(0, new);
            }
        }
    }
}

/// Take the confirmed rows of one edge out of the pages.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn take_edge(pages: &mut [Page], out: &mut [Furnished], foot: bool) {
    // For each page: its confirmed rows, and which of their numbers count.
    let mut confirmed: Vec<HashMap<usize, Vec<bool>>> = vec![HashMap::new(); pages.len()];
    for cluster in repeated(pages, foot) {
        let (which, number) = counting(&cluster);
        for (page, row, _) in &cluster.rows {
            if let Some(map) = confirmed.get_mut(*page) {
                map.insert(*row, which.clone());
            }
            if let Some(f) = out.get_mut(*page) {
                f.number = f.number.or(number);
            }
        }
    }
    for ((page, furnished), mut rows) in pages.iter_mut().zip(out).zip(confirmed) {
        let edges = std::mem::take(if foot { &mut page.foot } else { &mut page.head });
        let mut back = Vec::new();
        let running = if foot {
            &mut furnished.foot
        } else {
            &mut furnished.head
        };
        for (i, edge) in edges.into_iter().enumerate() {
            let Some(which) = rows.remove(&i) else {
                back.push(edge);
                continue;
            };
            let at = if foot {
                page.height - edge.para.bottom
            } else {
                edge.para.top
            };
            running.at = Some(running.at.map_or(at, |a: f64| a.min(at)));
            let mut para = edge.para;
            keep_marker(&mut para);
            let mut p = para.p;
            number_fields(&mut p, &which);
            running.sign.push_str(&text_of(&p));
            running.sign.push('\n');
            p.before = 0.0;
            running.paragraphs.push(p);
        }
        put_back(page, back, foot);
    }
}

/// Take headers and footers out of the pages.
pub(super) fn take(pages: &mut [Page]) -> Vec<Furnished> {
    let mut out: Vec<Furnished> = pages.iter().map(|_| Furnished::default()).collect();
    take_edge(pages, &mut out, false);
    take_edge(pages, &mut out, true);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_in_text() {
        let found = |t: &str| numbers(t).iter().map(|n| n.value).collect::<Vec<_>>();
        assert_eq!(found("Page 12 of 30"), [12, 30]);
        assert_eq!(found("iv"), [4]);
        assert_eq!(found("XII / mix"), [12]);
        assert_eq!(found("Civil Vivid"), Vec::<i64>::new());
        assert_eq!(found("A4b"), [4]);
    }
}
