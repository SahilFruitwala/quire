//! `redact`.

mod trim;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use quire_pdf::redact::ImageRedaction;
use quire_pdf::{
    Document, OutlineItem, Rect, RedactOptions, Redaction, SaveOptions, SearchOptions, TextLine,
    TextOptions,
};

use super::matches::{self, bounds};
use crate::args::{Area, Redact};
use crate::error::{Context, Error, Result, Status};
use crate::io::{self, Input, Session};
use crate::pages;
use crate::show::{count, printable};
use trim::{affordable, trim};

/// The boxes to redact on one page, in displayed coordinates.
#[derive(Default)]
struct Boxes {
    /// Text matches pulled in between their neighbours, and the areas.
    trimmed: Vec<Rect>,
    /// The same, with the matches' whole boxes.
    full: Vec<Rect>,
}

/// Boxes by 0-based page.
type Plan = BTreeMap<usize, Boxes>;

struct Redacted {
    bytes: Vec<u8>,
    /// The document the bytes were saved from, with its warnings.
    source: Input,
    reports: BTreeMap<usize, Redaction>,
    /// Pages where some of the text can still be found.
    leaks: BTreeSet<usize>,
}

pub fn run(session: &Session, args: &Redact) -> Result<Status> {
    if args.text.iter().any(|t| t.trim().is_empty()) {
        return Err(Error::new("--text is empty"));
    }
    let output = &args.output.output;
    session.check_output(output, &[&args.input])?;
    let data = session.read(&args.input)?;
    let input = session.open_bytes(io::input_name(&args.input), data.clone())?;
    let selected = if args.text.is_empty() {
        Vec::new()
    } else {
        pages::unique(pages::select(&input, args.pages.as_deref())?)
    };

    let mut plan = Plan::new();
    let missing = plan_text(&input, args, &selected, &mut plan)?;
    if !missing.is_empty() {
        session.warnings(&input.name, &input.doc);
        for text in missing {
            let text = printable(text);
            io::say(format_args!("{}: \"{text}\" not found", input.name));
        }
        return Ok(Status::Negative);
    }
    plan_areas(&input, &args.area, &mut plan)?;

    let options = RedactOptions {
        fill: (!args.no_box).then_some([0.0; 3]),
    };
    let attempt = |input: Input, full: &BTreeSet<usize>| {
        redact(input, args, &selected, &plan, full, &options)
    };
    let name = input.name.clone();
    let mut done = attempt(input, &BTreeSet::new())?;

    // Take the whole boxes where text survived, and where pixels were
    // painted: a trimmed box leaves the edges of what it covers in an image.
    let retry: BTreeSet<usize> = plan
        .iter()
        .filter(|(page, boxes)| {
            boxes.trimmed != boxes.full
                && (done.leaks.contains(page)
                    || done
                        .reports
                        .get(page)
                        .is_some_and(|r| r.images != ImageRedaction::default()))
        })
        .map(|(&page, _)| page)
        .collect();
    if !retry.is_empty() {
        // Again from the document as it was.
        done = attempt(session.open_bytes(name.clone(), data)?, &retry)?;
    }
    if let Some(page) = done.leaks.first() {
        return Err(Error::about(
            &name,
            format_args!(
                "page {}: the text can still be found after redacting; nothing was written",
                page + 1
            ),
        ));
    }

    session.warnings(&name, &done.source.doc);
    io::write_output(output, &done.bytes)?;
    for (&page, report) in &done.reports {
        session.note(format_args!(
            "{name}: page {}: {}",
            page + 1,
            removed(report)
        ));
    }
    if done.reports.values().any(|r| r.kept_unreadable > 0) {
        // Not a note: `--quiet` must not hide that the redaction may leak.
        io::say(format_args!(
            "{name}: warning: parts of the file could not be read, so some removed content \
             may remain in the output"
        ));
    }
    for place in elsewhere(&done.source.doc, args) {
        io::say(format_args!(
            "{name}: warning: the text is also in the {place}, which redact does not change"
        ));
    }
    session.encryption_note([&done.source]);
    Ok(Status::Success)
}

/// Add the boxes of every match of `--text`; returns the texts not found.
fn plan_text<'a>(
    input: &Input,
    args: &'a Redact,
    selected: &[usize],
    plan: &mut Plan,
) -> Result<Vec<&'a str>> {
    let options = SearchOptions {
        case_sensitive: args.case_sensitive,
    };
    let mut found = vec![false; args.text.len()];
    for &index in selected {
        let page = input
            .doc
            .page_text(index, &TextOptions::default())
            .context(&format!("{}: page {}", input.name, index + 1))?;
        let lines: Vec<&TextLine> = page.lines().collect();
        let mut runs = Vec::new();
        for (text, found) in args.text.iter().zip(&mut found) {
            let matches = matches::find(&page, &lines, text, &options);
            *found |= !matches.is_empty();
            runs.extend(matches.into_iter().flatten());
        }
        if runs.is_empty() {
            continue;
        }
        // Characters that some match removes, and the rest that show.
        let removed: HashSet<(usize, usize)> = runs
            .iter()
            .filter_map(|r| r.at)
            .flat_map(|(line, first, last)| (first..=last).map(move |c| (line, c)))
            .collect();
        let mut others = Vec::new();
        for (l, line) in lines.iter().enumerate() {
            for (c, ch) in line.chars.iter().enumerate() {
                // A synthetic space has no glyph to lose.
                if !removed.contains(&(l, c)) && !ch.synthetic {
                    others.push(bounds(ch.quad));
                }
            }
        }
        let trimming = affordable(runs.len(), others.len());
        let boxes = plan.entry(index).or_default();
        for run in runs {
            boxes.full.push(run.bbox);
            // Rotated and vertical text keeps its whole box.
            let matched = run.at.filter(|_| trimming).and_then(|(line, first, last)| {
                let line = lines.get(line)?;
                let upright = !line.vertical && line.dir.0 > 0.999;
                line.chars.get(first..=last).filter(|_| upright)
            });
            boxes.trimmed.push(match matched {
                Some(chars) => {
                    let chars: Vec<Rect> = chars.iter().map(|c| bounds(c.quad)).collect();
                    trim(run.bbox, &chars, &others)
                }
                None => run.bbox,
            });
        }
    }
    Ok(args
        .text
        .iter()
        .zip(found)
        .filter(|(_, found)| !found)
        .map(|(text, _)| text.as_str())
        .collect())
}

fn plan_areas(input: &Input, areas: &[Area], plan: &mut Plan) -> Result<()> {
    let pages = input.doc.pages().context(&input.name)?.len();
    for area in areas {
        let index = area.page.checked_sub(1).filter(|&i| i < pages);
        let Some(index) = index else {
            return Err(Error::about(
                &input.name,
                format_args!("page {} is out of range 1-{pages}", area.page),
            ));
        };
        let [x0, y0, x1, y1] = area.corners;
        let rect = Rect::new(x0, y0, x1, y1);
        let boxes = plan.entry(index).or_default();
        boxes.trimmed.push(rect);
        boxes.full.push(rect);
    }
    Ok(())
}

/// Redact and save `input`, with whole boxes on the pages in `full`, then
/// open the result and look for the text again.
fn redact(
    mut input: Input,
    args: &Redact,
    selected: &[usize],
    plan: &Plan,
    full: &BTreeSet<usize>,
    options: &RedactOptions,
) -> Result<Redacted> {
    let mut reports = BTreeMap::new();
    for (&index, boxes) in plan {
        let rects = if full.contains(&index) {
            &boxes.full
        } else {
            &boxes.trimmed
        };
        let report = input
            .doc
            .redact_with(index, rects, options)
            .context(&format!("{}: page {}", input.name, index + 1))?;
        reports.insert(index, report);
    }
    // A full save: an incremental one would keep what was removed.
    let save = SaveOptions {
        compress: true,
        ..SaveOptions::default()
    };
    let bytes = input.doc.save(&save).context(&input.name)?;

    let saved =
        Document::open(bytes.clone(), quire_pdf::OpenOptions::default()).context(&input.name)?;
    let search = SearchOptions {
        case_sensitive: args.case_sensitive,
    };
    let mut leaks = BTreeSet::new();
    for &index in selected {
        let page = saved
            .page_text(index, &TextOptions::default())
            .context(&format!("{}: page {}", input.name, index + 1))?;
        if args
            .text
            .iter()
            .any(|t| !page.search(t, &search).is_empty())
        {
            leaks.insert(index);
        }
    }
    Ok(Redacted {
        bytes,
        source: input,
        reports,
        leaks,
    })
}

/// The places outside page content that still hold some of `--text`.
fn elsewhere(doc: &Document, args: &Redact) -> Vec<&'static str> {
    let fold = |s: &str| {
        if args.case_sensitive {
            s.to_owned()
        } else {
            s.to_lowercase()
        }
    };
    let texts: Vec<String> = args.text.iter().map(|t| fold(t.trim())).collect();
    let holds = |s: &str| {
        let s = fold(s);
        texts.iter().any(|t| s.contains(t))
    };

    let m = doc.metadata().unwrap_or_default();
    let metadata = [m.title, m.author, m.subject, m.keywords, m.creator]
        .iter()
        .flatten()
        .any(|s| holds(s));
    let fields = doc.fields().unwrap_or_default();
    let annotations = (0..doc.pages().map_or(0, |p| p.len()))
        .flat_map(|page| doc.annotations(page).unwrap_or_default())
        .any(|a| [a.contents, a.author].iter().flatten().any(|s| holds(s)));
    [
        ("metadata", metadata),
        (
            "bookmarks",
            any_title(&doc.outline().unwrap_or_default(), &holds),
        ),
        (
            "form fields",
            fields.iter().any(|f| f.value.iter().any(|v| holds(v))),
        ),
        ("annotations", annotations),
    ]
    .into_iter()
    .filter_map(|(place, found)| found.then_some(place))
    .collect()
}

fn any_title(items: &[OutlineItem], holds: &impl Fn(&str) -> bool) -> bool {
    items
        .iter()
        .any(|i| holds(&i.title) || any_title(&i.children, holds))
}

fn removed(r: &Redaction) -> String {
    let parts: Vec<String> = [
        (r.text.glyphs, "character"),
        (r.images.painted, "painted-over image"),
        (r.images.removed, "whole image"),
        (r.line_art.paths + r.line_art.shadings, "drawing"),
        (r.annotations, "annotation"),
        (r.fields, "form field"),
    ]
    .into_iter()
    .filter(|&(n, _)| n > 0)
    .map(|(n, noun)| count(n, noun))
    .collect();
    if parts.is_empty() {
        "nothing to remove".to_owned()
    } else {
        format!("removed {}", parts.join(", "))
    }
}
