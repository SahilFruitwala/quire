//! The runs of a paragraph (step 10): characters with one style and link,
//! and the joins between lines.

use crate::markdown::{Joint, joint};

use super::super::model::{Inline, Link, Placed, RunStyle, Script};
use super::chars::{Atom, Ch, Line, half};
use super::fonts::Face;

/// What runs are made from: the page's characters, fonts and links.
#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub chars: &'a [Ch],
    pub faces: &'a [Face],
    pub links: &'a [(super::index::Box4, Link)],
}

/// A right-to-left letter: Hebrew, Arabic and their neighbours.
pub(super) fn right_to_left(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}')
}

/// The bullets of symbol fonts, as ordinary fonts have them.
pub(super) fn symbol(c: char) -> char {
    match c {
        '\u{f0b7}' => '•',
        '\u{f0a7}' => '▪',
        '\u{f0d8}' => '➢',
        '\u{f0fc}' => '✔',
        '\u{f076}' => '❖',
        '\u{f0a8}' => '□',
        _ => c,
    }
}

/// The content of a paragraph as it is put together.
pub(super) struct Runs<'a> {
    source: Source<'a>,
    pub content: Vec<Inline>,
    /// A space that goes before the next character.
    space: bool,
    /// Characters taken out for good: the hyphens of broken words.
    pub dropped: String,
}

impl<'a> Runs<'a> {
    pub fn new(source: Source<'a>) -> Runs<'a> {
        Runs {
            source,
            content: Vec::new(),
            space: false,
            dropped: String::new(),
        }
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn style(&self, c: &Ch, line: &Line) -> RunStyle {
        let face = self
            .source
            .faces
            .get(c.style.font)
            .copied()
            .unwrap_or_default();
        let raised = line.base - c.base;
        let small = c.size <= 0.8 * line.size;
        let script = if small && raised >= 0.12 * line.size {
            Script::Super
        } else if small && raised <= -0.12 * line.size {
            Script::Sub
        } else {
            Script::Normal
        };
        let size = if script == Script::Normal {
            c.size
        } else {
            line.size
        };
        RunStyle {
            font: face.font,
            size: half(size).clamp(1.0, 1638.0),
            bold: face.bold,
            italic: face.italic,
            underline: c.style.underline,
            strike: c.style.strike,
            colour: c.style.colour,
            shade: c.style.shade,
            script,
            rtl: right_to_left(c.c),
            scale: 1.0,
        }
    }

    /// Add a character, after the space that is due.
    fn text(&mut self, c: char, style: RunStyle, link: Option<Link>) {
        if std::mem::take(&mut self.space) {
            self.gap(style, link.as_ref());
        }
        self.push(c, style, link);
    }

    /// Add a character of a style, in the run before when it is the same.
    fn push(&mut self, c: char, style: RunStyle, link: Option<Link>) {
        match self.content.last_mut() {
            Some(Inline::Text {
                text,
                style: s,
                link: l,
            }) if *s == style && *l == link => text.push(c),
            _ => self.content.push(Inline::Text {
                text: c.to_string(),
                style,
                link,
            }),
        }
    }

    /// The space between the last text and what comes, in the style they
    /// share.
    fn gap(&mut self, next: RunStyle, next_link: Option<&Link>) {
        let (style, link) = match self.content.last() {
            Some(Inline::Text { style, link, .. }) => (style, link),
            Some(Inline::Picture(_)) => return self.push(' ', next, next_link.cloned()),
            _ => return,
        };
        let style = RunStyle {
            underline: style.underline && next.underline,
            strike: style.strike && next.strike,
            shade: style.shade.filter(|_| style.shade == next.shade),
            script: Script::Normal,
            ..*style
        };
        let link = link.clone().filter(|l| Some(l) == next_link);
        self.push(' ', style, link);
    }

    pub fn inline(&mut self, inline: Inline) {
        self.space = false;
        self.content.push(inline);
    }

    /// Add the atoms of a line, without the first `skip`.
    pub fn line(&mut self, line: &Line, skip: usize) {
        for atom in line.atoms.iter().skip(skip) {
            match *atom {
                Atom::Space => self.space = !self.content.is_empty(),
                Atom::Tab { .. } => self.inline(Inline::Tab),
                Atom::Picture {
                    index,
                    width,
                    height,
                } => {
                    if std::mem::take(&mut self.space) {
                        self.gap(RunStyle::default(), None);
                    }
                    self.inline(Inline::Picture(Placed {
                        picture: index,
                        width,
                        height,
                        float: None,
                    }));
                }
                Atom::Ch(i) => {
                    let Some(c) = self.source.chars.get(i) else {
                        continue;
                    };
                    if c.space {
                        self.space = !self.content.is_empty();
                        continue;
                    }
                    let style = self.style(c, line);
                    let link = c
                        .style
                        .link
                        .and_then(|l| self.source.links.get(l))
                        .map(|(_, l)| l.clone());
                    self.text(symbol(c.c), style, link);
                }
            }
        }
    }

    /// Go from one line to the next: `next` is its first character.
    pub fn join(&mut self, next: Option<char>) {
        let Some(next) = next else {
            return;
        };
        self.space = false;
        match self.content.last() {
            Some(Inline::Text { .. }) => {}
            Some(Inline::Picture(_)) => {
                self.space = true;
                return;
            }
            _ => return,
        }
        let back = self
            .content
            .iter()
            .rev()
            .map_while(|i| match i {
                Inline::Text { text, .. } => Some(text),
                _ => None,
            })
            .flat_map(|t| t.chars().rev())
            .skip_while(|c| *c == ' ');
        match joint(back, next) {
            Some(Joint::Dehyphenate) => self.drop_last(),
            Some(Joint::Space) => self.space = true,
            Some(Joint::Nothing) | None => {}
        }
    }

    fn drop_last(&mut self) {
        let Some(Inline::Text { text, .. }) = self.content.last_mut() else {
            return;
        };
        if let Some(c) = text.pop() {
            self.dropped.push(c);
        }
        if text.is_empty() {
            self.content.pop();
        }
    }
}
