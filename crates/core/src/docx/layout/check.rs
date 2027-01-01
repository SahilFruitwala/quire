//! A check for debug builds: every character of a page that shows is in the
//! document's blocks or in a picture, and nowhere twice.

use std::collections::BTreeMap;

use super::super::model::{Block, Inline, Paragraph};
use super::chars::Ch;
use super::flow::Item;
use super::page::Page;
use super::runs::symbol;

struct Count(BTreeMap<char, i64>);

impl Count {
    fn add(&mut self, c: char, by: i64) {
        if !c.is_whitespace() && c != '\u{feff}' {
            let n = self.0.entry(c).or_insert(0);
            *n = n.saturating_add(by);
        }
    }

    fn text(&mut self, s: &str) {
        for c in s.chars() {
            self.add(symbol(c), -1);
        }
    }

    fn paragraph(&mut self, p: &Paragraph) {
        for inline in &p.content {
            match inline {
                Inline::Text { text, .. } => self.text(text),
                Inline::Box(b) => {
                    for p in &b.paragraphs {
                        self.paragraph(p);
                    }
                }
                _ => {}
            }
        }
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for b in blocks {
            match b {
                Block::Paragraph(p) => self.paragraph(p),
                Block::Table(t) => {
                    for cell in t.rows.iter().flat_map(|r| &r.cells) {
                        self.blocks(&cell.blocks);
                    }
                }
            }
        }
    }
}

/// What differs, as "character: missing count" (negative for extra).
pub(super) fn lost(page: &Page, chars: &[Ch], pictured: &[bool], dropped: &str) -> Option<String> {
    let mut count = Count(BTreeMap::new());
    for (c, &gone) in chars.iter().zip(pictured) {
        if !gone && !c.space {
            count.add(symbol(c.c), 1);
        }
    }
    count.text(dropped);
    for item in page
        .zones
        .iter()
        .flat_map(|z| &z.columns)
        .flat_map(|c| &c.items)
    {
        match item {
            Item::Para(p) => {
                count.paragraph(&p.p);
                if let Some(m) = &p.marker {
                    count.text(&m.text);
                }
            }
            Item::Table { table, .. } => {
                for cell in table.rows.iter().flat_map(|r| &r.cells) {
                    count.blocks(&cell.blocks);
                }
            }
        }
    }
    for edge in page.head.iter().chain(&page.foot) {
        count.paragraph(&edge.para.p);
        if let Some(m) = &edge.para.marker {
            count.text(&m.text);
        }
    }
    // Leader dots are left out before the art is found, so those inside a
    // picture are counted twice over.
    let mut dots = chars
        .iter()
        .zip(pictured)
        .filter(|&(c, &gone)| gone && c.c == '.')
        .count();
    if let Some(n) = count.0.get_mut(&'.').filter(|n| **n < 0) {
        let back = i64::try_from(std::mem::take(&mut dots)).unwrap_or(0);
        *n = n.saturating_add(back).min(0);
    }
    let wrong: Vec<String> = count
        .0
        .into_iter()
        .filter(|&(_, n)| n != 0)
        .take(20)
        .map(|(c, n)| format!("{c:?}: {n}"))
        .collect();
    (!wrong.is_empty()).then(|| wrong.join(", "))
}
