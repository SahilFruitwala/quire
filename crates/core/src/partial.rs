//! Reading pages from a file whose bytes have only partly arrived (D292).
//!
//! [`Document::open_partial`] takes the length of a file, the caller puts
//! bytes in with [`Document::supply`], and [`Document::prepare_page`] says
//! which ranges a page still needs:
//!
//! 1. Call `prepare_page`. While it returns ranges, supply them and call it
//!    again.
//! 2. Read that page (`page_info`, `render_page`, `page_text`).
//! 3. Call [`Document::take_missing`]. If it returns ranges, the read is
//!    worthless (its result or error): supply them and go back to 1.
//!
//! Only the prepared page may be read. Links, the outline and destinations,
//! which lead to other pages, need the finished document, as does every edit.
//!
//! Bytes not yet there are zeros in the buffer and are never parsed: every
//! parse runs on a slice cut at the end of the run of bytes present where it
//! starts. An object that isn't all there reads as null, without a warning
//! and without being cached.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use crate::document::{Document, OpenOptions};
use crate::error::{Diagnostics, Error, ErrorKind, LimitKind, Result};
use crate::object::{Dict, Name, ObjId, Object};
use crate::pagetree::{INHERITABLE, KeptTree, Page, PageTree, inherit, is_node};
use crate::parser::Parser;
use crate::xref::{self, Section, Xref, XrefEntry};

/// Where the header and a linearization dictionary are looked for.
const HEAD: usize = 1024 + 5;
/// Where `startxref` is looked for.
const TAIL: usize = 1024;
/// The least asked for past the end of what is present.
const CHUNK: usize = 64 * 1024;
/// The object number the pages that weren't prepared refer to. No object
/// has it.
const BLANK: u32 = u32::MAX;

/// What the document has been built from so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Nothing usable yet.
    Start,
    /// The first-page section of a linearized file alone.
    FirstPage,
    /// The whole cross-reference chain.
    Full,
    /// Every byte: an ordinary open.
    Whole,
}

#[derive(Debug)]
pub(crate) struct Partial {
    /// The bytes present: sorted, merged ranges.
    have: Vec<Range<usize>>,
    /// Bytes a read wanted and did not have, in the same form.
    missing: RefCell<Vec<Range<usize>>>,
    /// Counts the wants, so a load can tell that it had one.
    hits: Cell<u32>,
    /// A read wanted an object the first-page section doesn't list.
    unlisted: Cell<bool>,
    /// Where objects and cross-reference sections start, ascending: an
    /// object ends no later than the next of these.
    bounds: Vec<usize>,
    /// What the whole chain still lacked while the first page was read
    /// without it.
    far: Vec<Range<usize>>,
    state: State,
    opts: OpenOptions,
    /// Warnings and glyphs as they were before the current read.
    diag: Diagnostics,
    glyphs: Vec<u32>,
}

/// The end of the run of present bytes holding `offset`, or `offset` if it
/// is absent.
pub(crate) fn upto(have: &[Range<usize>], offset: usize) -> usize {
    let i = have.partition_point(|r| r.end <= offset);
    match have.get(i) {
        Some(r) if r.start <= offset => r.end,
        _ => offset,
    }
}

/// Add `r` to a sorted list of merged ranges.
fn add(set: &mut Vec<Range<usize>>, mut r: Range<usize>) {
    if r.start >= r.end {
        return;
    }
    let i = set.partition_point(|x| x.end < r.start);
    while let Some(x) = set.get(i).filter(|x| x.start <= r.end) {
        r = r.start.min(x.start)..r.end.max(x.end);
        set.remove(i);
    }
    set.insert(i, r);
}

/// Add the parts of `r` that are not in `have` to `out`.
fn gaps(have: &[Range<usize>], r: Range<usize>, out: &mut Vec<Range<usize>>) {
    let mut at = r.start;
    for h in have {
        if h.start >= r.end {
            break;
        }
        add(out, at..h.start);
        at = at.max(h.end);
    }
    add(out, at..r.end);
}

fn int(dict: &Dict, key: &[u8]) -> Option<usize> {
    usize::try_from(dict.get(key)?.as_integer()?).ok()
}

impl Partial {
    /// Note that `r` is needed; nothing if it is all present.
    fn want(&self, r: Range<usize>) {
        if r.start < r.end && upto(&self.have, r.start) < r.end {
            gaps(&self.have, r, &mut self.missing.borrow_mut());
            self.hits.set(self.hits.get().wrapping_add(1));
        }
    }

    /// Something read at `place` may run on past `cut`, where the present
    /// bytes end. Asks for as much again as was there, so that a large one
    /// takes few rounds.
    fn more(&self, len: usize, place: usize, cut: usize) {
        let n = CHUNK.max(cut.saturating_sub(place));
        self.want(cut..cut.saturating_add(n).min(len));
    }

    pub(crate) fn hits(&self) -> u32 {
        self.hits.get()
    }

    /// Whether the `len` bytes at `offset` are present.
    pub(crate) fn has(&self, offset: usize, len: usize) -> bool {
        upto(&self.have, offset) >= offset.saturating_add(len)
    }

    /// A read asked for object `num`, which the xref doesn't list.
    pub(crate) fn not_listed(&self, num: u32, len: usize) {
        if num == BLANK {
            // A page nobody prepared was read: only everything will do.
            self.want(0..len);
        } else if self.state == State::FirstPage {
            // The rest of the xref may list it.
            self.unlisted.set(true);
            self.hits.set(self.hits.get().wrapping_add(1));
        }
    }

    /// The bytes to parse the object at `offset` from, or `None` (noting
    /// what is needed) if it isn't all there.
    pub(crate) fn object_view<'a>(&self, data: &'a [u8], offset: usize) -> Option<&'a [u8]> {
        let next = self.bounds.partition_point(|&b| b <= offset);
        let end = self.bounds.get(next).copied().unwrap_or(data.len());
        let cut = upto(&self.have, offset);
        if cut < end {
            self.want(offset..end);
            return None;
        }
        Some(data.get(..cut).unwrap_or(data))
    }

    /// The object at `offset`, parsed from `view`, failed or warned. True if
    /// that may be because the view is cut short; asks for more then.
    pub(crate) fn cut_short(&self, len: usize, offset: usize, view: usize) -> bool {
        if view < len {
            self.more(len, offset, view);
            return true;
        }
        false
    }

    /// [`xref::read_section`] on the bytes present. A section that fails or
    /// warns where bytes are missing is asked for again with more of them.
    fn section(
        &self,
        data: &[u8],
        at: usize,
        diag: &mut Diagnostics,
        places: &mut Vec<usize>,
    ) -> Result<Section> {
        let limits = &self.opts.limits;
        let mut local = Diagnostics::new(self.opts.strict, limits.max_warnings_per_code);
        let res = xref::read_section_in(data, &self.have, at, limits, &mut local);
        let hybrid = res.as_ref().ok().and_then(|(_, d)| int(d, b"XRefStm"));
        let limit = matches!(&res, Err(e) if matches!(e.kind, ErrorKind::Limit(_)));
        if !limit && (res.is_err() || !local.counts().is_empty()) {
            let mark = self.hits();
            for place in [Some(at), hybrid].into_iter().flatten() {
                let cut = upto(&self.have, place);
                if cut < data.len() {
                    self.more(data.len(), place, cut);
                }
            }
            if self.hits() != mark {
                return Err(Error::new(ErrorKind::Xref, "more bytes needed"));
            }
        }
        places.push(at);
        places.extend(hybrid);
        diag.merge(local);
        res
    }

    /// The linearization parameter dictionary (F.3.3) of a file that is
    /// still as long as it says, and where the object ends.
    fn linear(&self, data: &[u8]) -> Option<(Dict, usize)> {
        let head = data.len().min(HEAD);
        if upto(&self.have, 0) < head || !data.starts_with(b"%PDF-") {
            return None;
        }
        let mut scratch = Diagnostics::new(false, 0);
        let mut parser = Parser::new(data.get(..head)?, &self.opts.limits, &mut scratch);
        let (_, obj) = parser.parse_indirect(0, &mut |_| None).ok()?;
        let Object::Dict(d) = obj else {
            return None;
        };
        d.get(b"Linearized")?;
        // /P: the page the first section is for.
        let whole = int(&d, b"L") == Some(data.len()) && int(&d, b"P").unwrap_or(0) == 0;
        whole.then(|| (d, parser.pos()))
    }

    /// `/N` of a linearization dictionary, if it can be believed.
    fn linear_count(&self, len: usize, dict: &Dict) -> Option<usize> {
        let max = usize::try_from(self.opts.limits.max_objects).unwrap_or(usize::MAX);
        int(dict, b"N").filter(|&n| n > 0 && n <= max.min(len))
    }
}

impl Document {
    /// A document of `len` bytes, none of which has arrived. Supply them
    /// with [`Document::supply`]; see [`Document::prepare_page`].
    pub fn open_partial(len: usize, opts: OpenOptions) -> Result<Document> {
        let too_big = || Error::limit(LimitKind::FileSize, "file is too large");
        if u64::try_from(len).unwrap_or(u64::MAX) > opts.limits.max_file_size {
            return Err(too_big());
        }
        let mut data = Vec::new();
        data.try_reserve_exact(len).map_err(|_| too_big())?;
        data.resize(len, 0);
        let xref = Xref {
            entries: Default::default(),
            trailer: Dict::new(),
            reconstructed: false,
            header_offset: 0,
            synthetic_root: None,
            pages_root: None,
            pending_objstms: Vec::new(),
        };
        let diag = Diagnostics::new(opts.strict, opts.limits.max_warnings_per_code);
        let mut doc = Document::build(Arc::new(data), xref, &opts, diag.clone());
        doc.partial = Some(Box::new(Partial {
            have: Vec::new(),
            missing: RefCell::default(),
            hits: Cell::new(0),
            unlisted: Cell::new(false),
            bounds: Vec::new(),
            far: Vec::new(),
            state: State::Start,
            opts,
            diag,
            glyphs: Vec::new(),
        }));
        Ok(doc)
    }

    /// Bytes of the file that have arrived, at `offset`. In any order; they
    /// may overlap what was supplied before.
    pub fn supply(&mut self, offset: usize, bytes: &[u8]) -> Result<()> {
        let bad = |m: &str| Error::new(ErrorKind::InvalidArgument, m.to_owned());
        let Some(p) = &mut self.partial else {
            return Err(bad("the document was not opened with open_partial"));
        };
        let at = offset..offset.saturating_add(bytes.len());
        let to = Arc::make_mut(&mut self.data).get_mut(at.clone());
        let Some(to) = to.filter(|to| to.len() == bytes.len()) else {
            return Err(bad("bytes past the end of the file"));
        };
        to.copy_from_slice(bytes);
        add(&mut p.have, at);
        Ok(())
    }

    /// Make page `page` (0-based) readable. An empty result: read it now,
    /// then call [`Document::take_missing`]. Otherwise these byte ranges
    /// (sorted, apart, none of them present) have to be supplied first.
    pub fn prepare_page(&mut self, page: usize) -> Result<Vec<Range<usize>>> {
        Ok(self.prepare(Some(page))?.err().unwrap_or_default())
    }

    /// The page count: `Ok(Ok(count))`, or `Ok(Err(ranges))` naming the
    /// bytes to supply before asking again. Before the file is complete the
    /// count is the one the file states (`/Count`, or `/N` if linearized).
    pub fn prepare_count(&mut self) -> Result<std::result::Result<usize, Vec<Range<usize>>>> {
        self.prepare(None)
    }

    /// What reads since [`Document::prepare_page`] wanted and did not have.
    /// Empty: what they gave is what the whole file gives. Otherwise discard
    /// it, supply these and start again at `prepare_page`.
    pub fn take_missing(&mut self) -> Vec<Range<usize>> {
        let Some(p) = &mut self.partial else {
            return Vec::new();
        };
        let mut out = std::mem::take(p.missing.get_mut());
        if p.unlisted.replace(false) {
            for r in &p.far {
                gaps(&p.have, r.clone(), &mut out);
            }
        }
        if !out.is_empty() {
            self.roll_back();
        }
        out
    }

    /// The whole file as an ordinary document, opened afresh with the same
    /// options. [`ErrorKind::InvalidArgument`] while bytes are missing; the
    /// document is gone either way.
    pub fn finish_partial(self) -> Result<Document> {
        let (data, opts) = self.into_partial_bytes()?;
        Document::open(data, opts)
    }

    /// The buffer and options of a partial document that has every byte,
    /// for a caller that opens it some other way.
    pub fn into_partial_bytes(mut self) -> Result<(Vec<u8>, OpenOptions)> {
        let len = self.data.len();
        match self.partial.take() {
            Some(p) if upto(&p.have, 0) == len => {
                let data = std::mem::take(&mut self.data);
                drop(self);
                Ok((Arc::unwrap_or_clone(data), p.opts))
            }
            _ => Err(Error::new(
                ErrorKind::InvalidArgument,
                "not a partial document with every byte supplied",
            )),
        }
    }

    /// Note the warnings as they are, to go back to.
    fn remember(&mut self) {
        let diag = self.diag().borrow().clone();
        let glyphs = self.missing_glyphs.borrow().clone();
        if let Some(p) = &mut self.partial {
            (p.diag, p.glyphs) = (diag, glyphs);
        }
    }

    /// Undo what reading without all the bytes left behind: warnings, and
    /// every cache made from objects that read as null.
    fn roll_back(&mut self) {
        let Some(p) = &self.partial else {
            return;
        };
        let (diag, glyphs) = (p.diag.clone(), p.glyphs.clone());
        *self.diag().borrow_mut() = diag;
        *self.missing_glyphs.borrow_mut() = glyphs;
        // Drops every derived cache.
        let _ = self.trailer_mut();
    }

    fn take_wanted(&mut self) -> Vec<Range<usize>> {
        let Some(p) = &mut self.partial else {
            return Vec::new();
        };
        p.unlisted.set(false);
        std::mem::take(p.missing.get_mut())
    }

    fn set_state(&mut self, state: State) {
        if let Some(p) = &mut self.partial {
            p.state = state;
        }
    }

    fn prepare(
        &mut self,
        page: Option<usize>,
    ) -> Result<std::result::Result<usize, Vec<Range<usize>>>> {
        // Whatever an attempt nobody asked about left behind.
        let _ = self.take_missing();
        self.remember();
        let out = self.attempt(page)?;
        match out {
            Ok(_) => self.remember(),
            Err(_) => self.roll_back(),
        }
        Ok(out)
    }

    fn attempt(
        &mut self,
        page: Option<usize>,
    ) -> Result<std::result::Result<usize, Vec<Range<usize>>>> {
        let len = self.data.len();
        if let Some(p) = &self.partial
            && p.state != State::Whole
            && upto(&p.have, 0) == len
        {
            let mut doc = Document::open_shared(Arc::clone(&self.data), p.opts.clone())?;
            doc.partial = self.partial.take();
            self.become_document(doc);
            self.set_state(State::Whole);
        }
        let state = self.partial.as_ref().map_or(State::Whole, |p| p.state);
        if state == State::Whole {
            let count = self.page_tree()?.pages.len();
            if let Some(n) = page.filter(|&n| n >= count) {
                self.page_info(n)?; // Fails: out of range.
            }
            return Ok(Ok(count));
        }
        if state != State::Full && !self.load_chain()? {
            let far = self.take_wanted();
            if far.is_empty() {
                return Ok(Err(self.rest()));
            }
            return self.early(page, far);
        }
        self.set_state(State::Full);
        let mark = self.wants();
        let found = self.find_page(page);
        match found {
            Some((count, found)) if self.wants() == mark => {
                if let Some(n) = page {
                    self.stand_in(count, n, found);
                    if n >= count {
                        self.page_info(n)?; // Fails: out of range.
                    }
                }
                Ok(Ok(count))
            }
            _ => {
                let wanted = self.take_wanted();
                Ok(Err(if wanted.is_empty() {
                    self.rest()
                } else {
                    wanted
                }))
            }
        }
    }

    fn wants(&self) -> u32 {
        self.partial.as_ref().map_or(0, |p| p.hits())
    }

    /// Every byte not present.
    fn rest(&self) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        if let Some(p) = &self.partial {
            gaps(&p.have, 0..self.data.len(), &mut out);
        }
        out
    }

    /// The chain isn't all there (`far` is what it lacks): a linearized file
    /// may already give the count and the first page.
    fn early(
        &mut self,
        page: Option<usize>,
        far: Vec<Range<usize>>,
    ) -> Result<std::result::Result<usize, Vec<Range<usize>>>> {
        let len = self.data.len();
        match page {
            None => {
                let count = self.partial.as_ref().and_then(|p| {
                    let (lin, _) = p.linear(&self.data)?;
                    p.linear_count(len, &lin)
                });
                Ok(count.ok_or(far))
            }
            Some(0) => {
                if let Some(count) = self.first_page()? {
                    if let Some(p) = &mut self.partial {
                        p.far = far;
                    }
                    return Ok(Ok(count));
                }
                let unlisted = self.partial.as_ref().is_some_and(|p| p.unlisted.get());
                let near = self.take_wanted();
                // These are at the start of the file, needed soonest; but an
                // unlisted object can be anywhere.
                Ok(Err(if unlisted || near.is_empty() {
                    far
                } else {
                    near
                }))
            }
            Some(_) => Ok(Err(far)),
        }
    }

    /// Become a document over `xref`, with the same buffer. `places` are the
    /// other offsets where an object must have ended.
    fn install(&mut self, xref: Xref, diag: Diagnostics, mut places: Vec<usize>) {
        places.extend(xref.entries.values().filter_map(|e| match e {
            XrefEntry::InUse { offset, .. } => Some(*offset),
            _ => None,
        }));
        places.push(self.data.len());
        // Offsets are far below 2^53.
        let keys: Vec<f64> = places.iter().map(|&o| o as f64).collect();
        let bounds = crate::sortkey::order_of(&keys)
            .into_iter()
            .filter_map(|i| places.get(i).copied())
            .collect();
        let Some(mut p) = self.partial.take() else {
            return;
        };
        p.bounds = bounds;
        p.state = State::Start;
        let mut doc = Document::build(Arc::clone(&self.data), xref, &p.opts, diag);
        doc.partial = Some(p);
        self.become_document(doc);
    }

    /// Replace this document, keeping the glyphs not yet asked about.
    fn become_document(&mut self, mut doc: Document) {
        doc.missing_glyphs = std::mem::take(&mut self.missing_glyphs);
        *self = doc;
    }

    /// Decryption and the catalog, as `open` checks them. False if bytes are
    /// missing (noted) or only a full open can tell what is wrong (nothing
    /// noted).
    fn check(&mut self, pages: bool) -> Result<bool> {
        let Some(opts) = self.partial.as_ref().map(|p| p.opts.clone()) else {
            return Ok(false);
        };
        let mark = self.wants();
        let res = self
            .setup_crypt(&opts)
            .and_then(|()| self.catalog_check(pages));
        if self.wants() != mark {
            return Ok(false);
        }
        match res {
            Ok(()) => Ok(true),
            Err(e) if matches!(e.kind, ErrorKind::Password | ErrorKind::Limit(_)) => Err(e),
            Err(_) => Ok(false),
        }
    }

    /// Build the document from the whole cross-reference chain. False as
    /// for [`Document::check`].
    fn load_chain(&mut self) -> Result<bool> {
        let data = Arc::clone(&self.data);
        let len = data.len();
        let Some(p) = &self.partial else {
            return Ok(false);
        };
        let mark = p.hits();
        p.want(0..len.min(HEAD));
        p.want(len.saturating_sub(TAIL)..len);
        if p.hits() != mark {
            return Ok(false);
        }
        let tail = data.get(len.saturating_sub(TAIL)..).unwrap_or_default();
        if !data.starts_with(b"%PDF-") || !tail.windows(9).any(|w| w == b"startxref") {
            return Ok(false);
        }
        let limits = &p.opts.limits;
        let mut diag = Diagnostics::new(p.opts.strict, limits.max_warnings_per_code);
        let mut places = Vec::new();
        // Where a linearized file's first page ends.
        places.extend(p.linear(&data).and_then(|(lin, _)| int(&lin, b"E")));
        // The chain is read again each round: rounds are few, and the large
        // sections are the last to arrive.
        let res = xref::find_startxref(&data, &mut diag).and_then(|start| {
            let mut read = |at, diag: &mut Diagnostics| p.section(&data, at, diag, &mut places);
            xref::load_chain(start, &mut read, limits, &mut diag)
        });
        let xref = match res {
            Ok(x) if x.root().is_some() => x,
            Err(e) if p.hits() == mark && matches!(e.kind, ErrorKind::Limit(_)) => return Err(e),
            _ => return Ok(false),
        };
        self.install(xref, diag, places);
        self.check(true)
    }

    /// Page 0 of a linearized file from its first-page section (Annex F),
    /// and the page count. `None` as for [`Document::check`].
    fn first_page(&mut self) -> Result<Option<usize>> {
        let data = Arc::clone(&self.data);
        let Some(p) = &self.partial else {
            return Ok(None);
        };
        let Some((lin, after)) = p.linear(&data) else {
            return Ok(None);
        };
        let number = int(&lin, b"O").and_then(|n| u32::try_from(n).ok());
        let (Some(count), Some(number)) = (p.linear_count(data.len(), &lin), number) else {
            return Ok(None);
        };
        if p.state != State::FirstPage {
            let limits = &p.opts.limits;
            let mut diag = Diagnostics::new(p.opts.strict, limits.max_warnings_per_code);
            let mut places = Vec::new();
            places.extend(int(&lin, b"E"));
            let mark = p.hits();
            let (entries, trailer) = match p.section(&data, after, &mut diag, &mut places) {
                Ok(section) => section,
                Err(e) if p.hits() == mark && matches!(e.kind, ErrorKind::Limit(_)) => {
                    return Err(e);
                }
                Err(_) => return Ok(None),
            };
            let xref = Xref {
                entries,
                trailer,
                reconstructed: false,
                header_offset: 0,
                synthetic_root: None,
                pages_root: None,
                pending_objstms: Vec::new(),
            };
            if xref.root().is_none() {
                return Ok(None);
            }
            self.install(xref, diag, places);
            // For the object lookups below and in `check` to be noted.
            self.set_state(State::FirstPage);
            let checked = self.check(false);
            if !matches!(checked, Ok(true)) {
                self.set_state(State::Start);
                return checked.map(|_| None);
            }
        }
        let Some(generation) = self.generation(number) else {
            return Ok(None);
        };
        let id = ObjId::new(number, generation);
        let Some(dict) = self.get(id)?.as_dict() else {
            return Ok(None);
        };
        // F.3.7: the first page carries these itself.
        let lacks = dict.get(b"Resources").is_none() || dict.get(b"MediaBox").is_none();
        if is_node(dict) || (lacks && dict.get(b"Parent").is_some()) {
            return Ok(None);
        }
        let page = Page {
            id,
            dict: dict.clone(),
        };
        self.stand_in(count, 0, Some(page));
        Ok(Some(count))
    }

    /// The page count and page `n`, without walking the tree. `None` when
    /// only a full walk would number the pages rightly, or bytes are
    /// missing (noted).
    fn find_page(&self, n: Option<usize>) -> Option<(usize, Option<Page>)> {
        let max = usize::try_from(self.limits().max_objects).unwrap_or(usize::MAX);
        let max = max.min(self.data.len());
        let count_of = |dict: &Dict| {
            let n = self.get_key(dict, b"Count").ok()?.as_integer()?;
            usize::try_from(n).ok().filter(|&n| n <= max)
        };
        let Some(Object::Ref(root)) = self.catalog().ok()?.get(b"Pages") else {
            return None;
        };
        let mut seen = BTreeSet::new();
        seen.insert(root.num);
        let mut dict = self.get(*root).ok()?.as_dict().filter(|d| is_node(d))?;
        let count = count_of(dict).filter(|&c| c > 0)?;
        let mut here = count;
        let mut left = n.unwrap_or(0);
        let mut inherited = Dict::new();
        for _ in 0..self.limits().max_resolve_depth {
            let Object::Array(kids) = self.get_key(dict, b"Kids").ok()? else {
                return None;
            };
            // More kids than pages: the count is wrong, or a kid is empty.
            if kids.len() > here {
                return None;
            }
            match n {
                None => return Some((count, None)),
                Some(n) if n >= count => return Some((count, None)),
                Some(_) => {}
            }
            for key in INHERITABLE {
                if let Some(v) = dict.get(key) {
                    inherited.insert(Name::new(key), v.clone());
                }
            }
            for kid in kids {
                // A walk skips these, or takes them once.
                if !seen.insert(kid.as_ref_id()?.num) {
                    return None;
                }
            }
            let (id, found) = if kids.len() == here {
                // Every kid is one page.
                let id = kids.get(left)?.as_ref_id()?;
                let found = self.get(id).ok()?.as_dict().filter(|d| !is_node(d))?;
                (id, found)
            } else {
                let mark = self.wants();
                let mut found = None;
                let mut passed = 0usize;
                for kid in kids {
                    let id = kid.as_ref_id()?;
                    let before = self.wants();
                    let d = self.get(id).ok()?.as_dict();
                    let pages = match d {
                        Some(d) if is_node(d) => count_of(d)?,
                        Some(_) => 1,
                        // Missing: go on, to ask for all of them at once.
                        None if self.wants() != before => 1,
                        None => return None,
                    };
                    let into = left.checked_sub(passed)?;
                    if into < pages && found.is_none() {
                        found = d.map(|d| (id, d, into, pages));
                    }
                    passed = passed.saturating_add(pages);
                    if passed > left {
                        break;
                    }
                }
                if self.wants() != mark {
                    return None;
                }
                let (id, d, into, pages) = found?;
                if is_node(d) {
                    (dict, here, left) = (d, pages, into);
                    continue;
                }
                (id, d)
            };
            let mut page = found.clone();
            inherit(&mut page, &inherited);
            return Some((count, Some(Page { id, dict: page })));
        }
        None
    }

    /// A page tree of `count` pages holding only page `n`. Reading another
    /// one asks for [`BLANK`].
    fn stand_in(&mut self, count: usize, n: usize, page: Option<Page>) {
        let mut dict = Dict::new();
        let nowhere = Object::Ref(ObjId::new(BLANK, 0));
        dict.insert(Name::from("MediaBox"), nowhere);
        let blank = Page {
            id: ObjId::new(0, 0),
            dict,
        };
        let mut tree = PageTree::default();
        tree.pages = vec![blank; count];
        if let (Some(slot), Some(page)) = (tree.pages.get_mut(n), page) {
            *slot = page;
        }
        *self.page_tree.borrow_mut() = KeptTree::new(&Arc::new(tree));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_merge() {
        let mut set = Vec::new();
        for r in [10..20, 30..40, 0..5, 5..6, 19..31, 50..50, 60..61] {
            add(&mut set, r);
        }
        assert_eq!(set, [0..6, 10..40, 60..61]);
        let mut out = Vec::new();
        gaps(&set, 2..70, &mut out);
        assert_eq!(out, [6..10, 40..60, 61..70]);
        assert_eq!([upto(&set, 0), upto(&set, 6), upto(&set, 39)], [6, 6, 40]);
    }
}
