//! Headings (step 12): what the outline names, else what is set larger than
//! the body, or bold on its own.

use std::collections::HashMap;

use crate::outline::{OutlineItem, OutlineTarget};

use super::super::model::Inline;
use super::page::Page;
use super::paragraph::Para;

/// The most headings that follow one another.
const MOST_TOGETHER: usize = 4;

/// A size this many times the body's is a heading's.
const LARGER: f64 = 1.15;
/// Most outline items read.
const MAX_ITEMS: usize = 20_000;

/// An outline item: its page, depth from 1, and title to compare.
struct Entry {
    page: usize,
    level: u8,
    title: String,
    found: bool,
}

/// Letters and digits only, in lowercase.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .take(200)
        .collect()
}

fn flatten(items: &[OutlineItem]) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut left: Vec<(&OutlineItem, u8)> = items.iter().rev().map(|i| (i, 1)).collect();
    while let Some((item, level)) = left.pop() {
        if out.len() >= MAX_ITEMS || left.len() >= MAX_ITEMS {
            break;
        }
        if let OutlineTarget::Page { page, .. } = item.target {
            out.push(Entry {
                page,
                level: level.min(6),
                title: plain(&item.title),
                found: false,
            });
        }
        left.extend(
            item.children
                .iter()
                .rev()
                .take(MAX_ITEMS)
                .map(|i| (i, level.saturating_add(1))),
        );
    }
    out
}

/// The paragraph's words, with the marker taken off them.
fn words(para: &Para) -> String {
    let mut out = para
        .marker
        .as_ref()
        .map_or_else(String::new, |m| m.text.clone());
    for inline in &para.p.content {
        match inline {
            Inline::Text { text, .. } => out.push_str(text),
            _ => out.push(' '),
        }
        if out.len() > 1000 {
            break;
        }
    }
    out
}

/// Short enough, and with a word in it.
fn may_head(para: &Para, words: &str) -> bool {
    (1..=3).contains(&para.lines)
        && words.chars().count() <= 200
        && words.chars().any(char::is_alphabetic)
}

/// Mark the headings among the body's paragraphs. `body` is the size most of
/// the document's text has.
pub(super) fn mark(pages: &mut [Page], outline: &[OutlineItem], body: f64) {
    let mut entries = flatten(outline);
    let mut by_page: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        by_page.entry(e.page).or_default().push(i);
    }
    let mut sizes = Vec::new();
    for (n, page) in pages.iter_mut().enumerate() {
        let wanted = by_page.get(&n).map_or(&[][..], Vec::as_slice);
        for para in page.paragraphs_mut() {
            let words = words(para);
            if !may_head(para, &words) {
                continue;
            }
            let title = plain(&words);
            let found = wanted.iter().take(200).find(|&&i| {
                entries
                    .get(i)
                    .is_some_and(|e| !e.found && !e.title.is_empty() && e.title == title)
            });
            if let Some(e) = found.and_then(|&i| entries.get_mut(i)) {
                e.found = true;
                para.p.heading = Some(e.level);
            } else if para.size >= LARGER * body {
                sizes.push(para.size);
            }
        }
    }
    sizes.sort_by(|a, b| b.total_cmp(a));
    sizes.dedup();
    let found = entries.iter().filter(|e| e.found).count();
    let outlined =
        !entries.is_empty() && found.saturating_mul(5) >= entries.len().saturating_mul(3);
    let bold_level = u8::try_from(sizes.len().saturating_add(1))
        .unwrap_or(6)
        .clamp(2, 6);
    for page in pages {
        // The paragraphs headed here, and not by the outline.
        let mut sized = Vec::new();
        for para in page.paragraphs_mut() {
            if para.p.heading.is_some() {
                sized.push(false);
                continue;
            }
            let words = words(para);
            if !may_head(para, &words) {
                sized.push(false);
                continue;
            }
            if para.size >= LARGER * body {
                let at = sizes.iter().position(|&s| s == para.size).unwrap_or(0);
                para.p.heading = u8::try_from(at.saturating_add(1).min(6)).ok();
            } else if !outlined
                && para.bold
                && para.lines == 1
                && para.marker.is_none()
                && para.size >= body
                && words.chars().count() <= 80
                && !words.trim_end().ends_with(['.', ',', ';'])
            {
                para.p.heading = Some(bold_level);
            }
            sized.push(para.p.heading.is_some());
        }
        // Headings one after another are text set large, which must not be
        // kept together as headings are.
        let many: Vec<bool> = sized
            .chunk_by(|a, b| a == b)
            .flat_map(|run| std::iter::repeat_n(run.len() > MOST_TOGETHER, run.len()))
            .collect();
        for ((para, sized), many) in page.paragraphs_mut().zip(sized).zip(many) {
            if sized && many {
                para.p.heading = None;
            }
        }
    }
}
