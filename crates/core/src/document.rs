//! The document model and object resolver (D13).
//!
//! A [`Document`] owns the file bytes. `open` reads only the xref and
//! trailer; objects are parsed on first access and cached in a per-object
//! `OnceCell`, so [`Document::get`] takes `&self` and hands out plain
//! references. Edits and new objects live in an overlay that shadows the
//! cache (and is the dirty set for a future incremental save).
//!
//! Resolver safety: an in-progress set catches reference cycles (the only
//! cycle a *resolver* can hit is an object whose parse needs itself, e.g. a
//! stream whose indirect `/Length` points back into the chain — that falls
//! back to the parser's `endstream` scan); a depth counter bounds nesting.
//!
//! Threading (D13): no global mutable state; every document is independent.
//! `OnceCell`/`RefCell`/`Cell` would be swapped for `OnceLock`/`Mutex`/atomics
//! in a thread-safe build without changing this API.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use crate::crypt::{Crypt, Opened};
use crate::error::{Diagnostics, Error, ErrorKind, LimitKind, Result, Warning, WarningCode};
use crate::filters;
use crate::history::{History, Step};
use crate::limits::Limits;
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};
use crate::objstm;
use crate::pagetree::PageTree;
use crate::parser::{EndstreamMemo, Parser};
use crate::work;
use crate::xref::{self, Xref, XrefEntry};

/// Fonts kept between content walks (D202).
const WALK_FONTS: usize = 512;

/// Immutable; not mutable global state.
static NULL: Object = Object::Null;

/// Options for [`Document::open`].
#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    pub strict: bool,
    pub limits: Limits,
    /// Password for an encrypted document: the user or the owner password.
    /// `None` tries the empty user password.
    pub password: Option<String>,
    /// CID → Unicode maps for Adobe character collections, for fonts that
    /// have no `/ToUnicode` (#125, D107). Empty by default.
    pub cid_maps: crate::unicode::CidMaps,
    /// Decoders for image formats opened as documents (#143, D145): WebP.
    /// Defaults to those built in ([`Codecs::builtin`](crate::Codecs)).
    pub codecs: crate::codecs::Codecs,
}

/// An open PDF document.
#[derive(Debug)]
pub struct Document {
    /// The file bytes. `Arc<Vec<u8>>` rather than `Arc<[u8]>`: taking a
    /// `Vec` by value then needs no copy (`Arc<[u8]>::from(Vec)` copies),
    /// which matters for large files in WASM, whose memory never shrinks.
    pub(crate) data: Arc<Vec<u8>>,
    xref: Xref,
    limits: Limits,
    strict: bool,
    diag: RefCell<Diagnostics>,
    /// The substitute fonts renders lacked, for a caller that loads fonts on
    /// demand: each entry is `slot << 16 | (Unicode >> 6)`, the slot a font
    /// that isn't embedded asks for and a block of 64 characters it wanted
    /// there. Distinct, at most 1,024, until
    /// [`Document::take_missing_glyphs`] empties it.
    pub(crate) missing_glyphs: RefCell<Vec<u32>>,
    /// The xref's object numbers, ascending: number `slots[i]` lives in
    /// `cells[i]`. A sorted list and a binary search, not a map: no map
    /// code or collect sort in the WASM, and a cheaper lookup (D104).
    slots: Vec<u32>,
    /// When `slots` is contiguous (`slots[i] == base + i`), `cell` indexes
    /// directly instead of binary-searching.
    dense_base: Option<u32>,
    /// True when every in-use xref entry has generation 0 (nearly all PDFs),
    /// letting `check_generation` skip the xref `BTreeMap` lookup.
    all_gen_zero: bool,
    cells: Vec<OnceCell<Object>>,
    /// Objects currently being loaded (cycle detection).
    in_progress: RefCell<BTreeSet<u32>>,
    /// Object streams already expanded into the cache.
    expanded: RefCell<BTreeSet<u32>>,
    depth: Cell<u32>,
    /// Bytes decoded in the current operation, against
    /// `Limits::max_total_decoded` (D140).
    decoded_total: Cell<u64>,
    /// Work done in the current operation, against `Limits::max_work`, and
    /// what the output's size adds to that limit.
    work: Cell<u64>,
    work_extra: Cell<u64>,
    /// Units of the current operation that its page's count leaves out.
    excused: Cell<u64>,
    /// The most work one operation has done on each page, or other owner of
    /// content, in [`work::KEPT_UNIT`]s, and the sum of those in units (see
    /// [`Document::start_page`]). This type of map shares its code with others
    /// in the WASM.
    page_work: RefCell<HashMap<ObjId, usize>>,
    file_work: Cell<u64>,
    /// The page the running operation is on, and what it may use there.
    on_page: Cell<Option<ObjId>>,
    page_room: Cell<u64>,
    /// Bytes of stream data put in by edits.
    added: u64,
    /// See [`EndstreamMemo`].
    endstream: EndstreamMemo,
    /// Nesting of [`Document::operation`] guards.
    op_depth: Cell<u32>,
    overlay: BTreeMap<u32, Object>,
    next_num: u32,
    /// Page tree, built on first use, and kept across the edits that leave
    /// it as a walk would give it, its changed pages aside (D254).
    pub(crate) page_tree: RefCell<crate::pagetree::KeptTree>,
    pub(crate) form: RefCell<crate::fill::KeptForm>,
    /// Structure-tree index for merge (D139), built on the second merge; cleared
    /// with the page tree on every mutation.
    pub(crate) struct_index: OnceCell<Arc<crate::merge::structure::Index>>,
    /// A merge has planned this document's structure tree before (D139).
    pub(crate) struct_merged: Cell<bool>,
    /// Parsed `/ToUnicode` streams by object (#125); cleared with the page
    /// tree on every mutation.
    to_unicode: RefCell<BTreeMap<ObjId, Arc<crate::unicode::ToUnicode>>>,
    /// Fonts loaded by content walks (text extraction, redaction) by font
    /// object, so a font is read once per document, not once per page
    /// (D202); cleared with the page tree on every mutation.
    walk_fonts: RefCell<BTreeMap<ObjId, Arc<crate::font::Font>>>,
    /// Glyph → text of embedded TrueType programs, by font file (#125).
    glyph_text: RefCell<BTreeMap<ObjId, Arc<crate::unicode::GlyphText>>>,
    /// From [`OpenOptions::cid_maps`].
    cid_maps: crate::unicode::CidMaps,
    /// From [`OpenOptions::codecs`]: also what a grayscale save decodes
    /// JPEG 2000 images with (D147).
    codecs: crate::codecs::Codecs,
    /// Parsed ICC profiles by stream (#119); `None` for unusable ones.
    icc: RefCell<BTreeMap<ObjId, Option<Arc<crate::render::icc::Profile>>>>,
    /// Decoded images kept between renders (D73).
    pub(crate) images: RefCell<crate::render::ImageCache>,
    /// Parsed content streams kept between renders (plan 3.4b).
    pub(crate) contents: RefCell<crate::render::ContentCache>,
    /// Image objects added by [`Document::place_image`], so placing the
    /// same picture again reuses its object (#172).
    pub(crate) placed_images: Vec<crate::stamp::Placed>,
    /// Page `/Contents` lists a draw left in the initial graphics state, so
    /// the next draw on the page neither decodes nor scans them. Cleared on
    /// every change; a draw carries it across its own. Sorted, so a draw
    /// finds its page's list without reading the others.
    pub(crate) balanced: Vec<Vec<ObjId>>,
    /// Fonts embedded by [`Document::add_font`] (#138), by [`FontId`].
    ///
    /// [`FontId`]: crate::textdraw::FontId
    pub(crate) fonts: Vec<crate::textdraw::Embedded>,
    /// Decryption context when the source file is encrypted.
    crypt: Option<Crypt>,
    /// Identifies this document's current contents: a new, globally unique
    /// value on creation and on every edit, so caches kept outside it (a
    /// `RenderCache`, D74) can tell when they are stale.
    stamp: u64,
    /// What the most recent successful save wrote (D212).
    pub(crate) last_save: RefCell<Option<crate::writer::SaveReport>>,
    /// What is present of a file still arriving (D292).
    pub(crate) partial: Option<Box<crate::partial::Partial>>,
    /// Undo and redo steps (D297); `None` until [`Document::enable_undo`].
    pub(crate) history: Option<Box<History>>,
}

/// A value no earlier call returned (D74).
pub(crate) fn next_stamp() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Document {
    /// Open a document: read the xref and trailer and check the catalog.
    pub fn open(data: impl Into<Vec<u8>>, opts: OpenOptions) -> Result<Document> {
        Document::open_shared(Arc::new(data.into()), opts)
    }

    pub(crate) fn open_shared(data: Arc<Vec<u8>>, opts: OpenOptions) -> Result<Document> {
        let mut diag = Diagnostics::new(opts.strict, opts.limits.max_warnings_per_code);
        let xref = xref::load(&data, &opts.limits, &mut diag)?;
        let mut doc =
            Document::place_synthetic_root(Document::build(Arc::clone(&data), xref, &opts, diag))?;
        doc.setup_crypt(&opts)?;
        let doc = doc.with_encrypted_objstms(&opts)?;
        // D14: no catalog is fatal. If the xref we loaded leads nowhere, the
        // lenient reader rebuilds it by scanning once before giving up.
        let doc = match doc.catalog_check(false) {
            Ok(()) => doc,
            Err(e) if matches!(e.kind, ErrorKind::Limit(_)) => return Err(e),
            Err(e) => {
                let mut diag = doc.diag.into_inner();
                diag.warn(Warning::new(
                    WarningCode::XrefReconstructed,
                    0,
                    format!("{}; rebuilding xref by scan", e.message()),
                ))?;
                let mut xref = xref::reconstruct(&data, &opts.limits)?;
                xref.header_offset = doc.xref.header_offset;
                let mut doc =
                    Document::place_synthetic_root(Document::build(data, xref, &opts, diag))?;
                doc.setup_crypt(&opts)?;
                let doc = doc.with_encrypted_objstms(&opts)?;
                doc.catalog_check(false)?;
                return Ok(doc);
            }
        };
        // The catalog is fine but its /Pages is missing: usually part of an
        // update chain was lost (e.g. a damaged /Prev). Rebuild by scan, but
        // keep the rebuild only if it finds the page tree; otherwise the file
        // simply has no tree and the loaded xref is the better one.
        match doc.catalog_check(true) {
            Ok(()) => Ok(doc),
            Err(e) if matches!(e.kind, ErrorKind::Limit(_)) => Err(e),
            // Strict mode never rebuilds silently; the page tree walk
            // reports the problem.
            Err(_) if doc.strict => Ok(doc),
            // A lost update chain leaves gaps: object numbers below /Size
            // with no xref entry at all. A complete table (such as anything
            // Quire writes) is trusted; a scan could only find look-alike
            // objects inside stream data.
            Err(_) if !doc.xref_has_gaps() => Ok(doc),
            Err(e) => {
                let Ok(mut xref) = xref::reconstruct(&data, &opts.limits) else {
                    return Ok(doc);
                };
                xref.header_offset = doc.xref.header_offset;
                let mut diag = doc.diag.borrow().clone();
                diag.warn(Warning::new(
                    WarningCode::XrefReconstructed,
                    0,
                    format!("{}; rebuilt xref by scan", e.message()),
                ))?;
                let rebuilt = Document::place_synthetic_root(Document::build(
                    Arc::clone(&data),
                    xref,
                    &opts,
                    diag,
                ))
                .and_then(|mut d| {
                    d.setup_crypt(&opts)?;
                    d.with_encrypted_objstms(&opts)
                });
                match rebuilt {
                    Ok(rebuilt) if rebuilt.catalog_check(true).is_ok() => Ok(rebuilt),
                    Ok(_) | Err(_) => Ok(doc),
                }
            }
        }
    }

    /// After a rebuild scan of an encrypted file: index the object streams
    /// the scan could not read (their data was still encrypted) and
    /// rebuild the document with those entries.
    fn with_encrypted_objstms(mut self, opts: &OpenOptions) -> Result<Document> {
        if self.crypt.is_none() || self.xref.pending_objstms.is_empty() {
            return Ok(self);
        }
        let mut found: Vec<(u32, XrefEntry)> = Vec::new();
        let mut scratch = Diagnostics::new(false, 0);
        // The rebuild scan's total over object streams applies here too,
        // failures included: each may have decoded up to the per-stream cap.
        let mut spent: u64 = 0;
        for num in &self.xref.pending_objstms {
            if spent >= self.limits.max_total_decoded {
                break;
            }
            let generation = match self.xref.get(*num) {
                Some(XrefEntry::InUse { generation, .. }) => generation,
                _ => continue,
            };
            let Ok(Object::Stream(s)) = self.get(ObjId::new(*num, generation)) else {
                continue;
            };
            // An unknown filter fails anyway, perhaps after others have run.
            if !self
                .direct_filters(&s.dict)
                .is_ok_and(|d| filters::known(&d))
            {
                continue;
            }
            let decoded = self.decoded(s);
            let cap = self.limits.max_stream_decoded;
            let out = decoded.as_ref().map_or(cap, |d| d.len() as u64);
            let raw = self.raw(s).map_or(0, |r| r.len() as u64);
            spent = spent.saturating_add(out.max(raw));
            let Ok(decoded) = decoded else {
                continue;
            };
            let Ok(header) = crate::objstm::read_header(&decoded, &s.dict, &mut scratch) else {
                continue;
            };
            for (index, e) in header.iter().enumerate() {
                let Ok(index) = u32::try_from(index) else {
                    break;
                };
                if self.xref.get(e.num).is_none() && !found.iter().any(|(n, _)| *n == e.num) {
                    found.push((
                        e.num,
                        XrefEntry::Compressed {
                            stream: *num,
                            index,
                        },
                    ));
                }
            }
        }
        if found.is_empty() {
            return Ok(self);
        }
        let mut xref = self.xref.clone();
        xref.pending_objstms.clear();
        xref.entries.extend(found);
        let crypt = self.crypt.take();
        let data = Arc::clone(&self.data);
        let diag = self.diag.into_inner();
        // The synthetic root (if any) was already placed in the overlay of
        // `self`; the rebuilt xref no longer carries it, so carry the
        // overlay over too.
        let overlay = std::mem::take(&mut self.overlay);
        let mut doc = Document::build(data, xref, opts, diag);
        doc.next_num = doc.next_num.max(self.next_num);
        doc.overlay = overlay;
        doc.crypt = crypt;
        Ok(doc)
    }

    /// Whether some object number below trailer `/Size` has no xref entry.
    /// A missing or unreadable `/Size` (a damaged trailer) means the table
    /// cannot be shown complete, so it counts as having gaps.
    fn xref_has_gaps(&self) -> bool {
        let Some(size) = self
            .xref
            .trailer
            .get(b"Size")
            .and_then(Object::as_integer)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
        else {
            return true;
        };
        let size = size.min(u32::try_from(self.limits.max_objects).unwrap_or(u32::MAX));
        (1..size).any(|n| self.xref.get(n).is_none())
    }

    /// Read trailer `/Encrypt` and validate the password. Must run before
    /// any other object is loaded: objects cached earlier stay undecrypted.
    pub(crate) fn setup_crypt(&mut self, opts: &OpenOptions) -> Result<()> {
        let Some(enc) = self.xref.trailer.get(b"Encrypt").cloned() else {
            return Ok(());
        };
        let (enc_id, mut dict) = match &enc {
            Object::Ref(id) => (Some(*id), self.get(*id)?.as_dict().cloned()),
            Object::Dict(d) => (None, Some(d.clone())),
            _ => (None, None),
        };
        let Some(mut dict) = dict.take() else {
            return Err(Error::new(
                ErrorKind::Encrypted,
                "trailer /Encrypt is not a dictionary",
            ));
        };
        // Resolve /CF and each crypt filter dictionary one level.
        if let Some(cf) = dict.get(b"CF").cloned() {
            let mut out = Dict::new();
            if let Some(cf) = self.resolve(&cf)?.as_dict() {
                for (k, v) in cf.iter() {
                    out.insert(k.clone(), self.resolve(v)?.clone());
                }
            }
            dict.insert(Name::from("CF"), Object::Dict(out));
        }
        for key in [&b"O"[..], b"U", b"OE", b"UE", b"P", b"Length", b"V", b"R"] {
            if let Some(v @ Object::Ref(_)) = dict.get(key).cloned() {
                let r = self.resolve(&v)?.clone();
                dict.insert(Name::new(key), r);
            }
        }
        let id0 = match self.xref.trailer.get(b"ID").cloned() {
            Some(id) => match self.resolve(&id)? {
                Object::Array(a) => match a.first().map(|o| self.resolve(o)) {
                    Some(Ok(Object::String(s))) => s.bytes.to_vec(),
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            },
            None => Vec::new(),
        };
        let mut crypt = Crypt::new(&dict, &id0, opts.password.as_deref())?;
        crypt.encrypt_id = enc_id;
        self.warn(Warning::new(
            WarningCode::Decrypted,
            0,
            format!(
                "document is encrypted (/R {}); opened with the {} password, output is saved unencrypted",
                crypt.revision,
                match crypt.opened {
                    Opened::User => "user",
                    Opened::Owner => "owner",
                }
            ),
        ))?;
        self.crypt = Some(crypt);
        Ok(())
    }

    /// Whether the source file was encrypted (and has been decrypted).
    /// A classic xref section of the source marked object 0 in use (see
    /// `Diagnostics::object_zero_in_use`).
    pub(crate) fn object_zero_in_use(&self) -> bool {
        self.diag.borrow().object_zero_in_use
    }

    pub fn was_encrypted(&self) -> bool {
        self.crypt.is_some()
    }

    /// Give a synthesized catalog (see [`Xref::synthetic_root`]) an object
    /// number and point the trailer at it.
    fn place_synthetic_root(mut doc: Document) -> Result<Document> {
        if let Some(cat) = doc.xref.synthetic_root.take() {
            let id = doc.add(Object::Dict(cat))?;
            doc.trailer_mut()
                .insert(Name::from("Root"), Object::Ref(id));
        }
        Ok(doc)
    }

    pub(crate) fn build(
        data: Arc<Vec<u8>>,
        xref: Xref,
        opts: &OpenOptions,
        diag: Diagnostics,
    ) -> Document {
        // The xref's keys come out in order.
        let slots: Vec<u32> = xref.entries.keys().copied().collect();
        let dense_base = slots.first().copied().filter(|&first| {
            slots.last().copied().is_some_and(|last| {
                last.saturating_sub(first) as usize == slots.len().saturating_sub(1)
            })
        });
        let all_gen_zero = xref
            .entries
            .values()
            .all(|e| !matches!(e, XrefEntry::InUse { generation, .. } if *generation != 0));
        let cells = std::iter::repeat_with(OnceCell::new)
            .take(slots.len())
            .collect();
        let max_num = xref.entries.keys().next_back().copied().unwrap_or(0);
        let size = xref
            .trailer
            .get(b"Size")
            .and_then(Object::as_integer)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        let next_num = size.max(max_num.saturating_add(1)).max(1);
        Document {
            data,
            xref,
            strict: opts.strict,
            limits: opts.limits.clone(),
            diag: RefCell::new(diag),
            missing_glyphs: RefCell::default(),
            slots,
            dense_base,
            all_gen_zero,
            cells,
            in_progress: RefCell::new(BTreeSet::new()),
            expanded: RefCell::new(BTreeSet::new()),
            depth: Cell::new(0),
            decoded_total: Cell::new(0),
            work: Cell::new(0),
            work_extra: Cell::new(0),
            excused: Cell::new(0),
            page_work: RefCell::default(),
            file_work: Cell::new(0),
            on_page: Cell::new(None),
            page_room: Cell::new(u64::MAX),
            added: 0,
            endstream: EndstreamMemo::default(),
            op_depth: Cell::new(0),
            overlay: BTreeMap::new(),
            next_num,
            page_tree: RefCell::default(),
            form: RefCell::default(),
            struct_index: OnceCell::new(),
            struct_merged: Cell::new(false),
            to_unicode: RefCell::default(),
            walk_fonts: RefCell::default(),
            glyph_text: RefCell::default(),
            cid_maps: opts.cid_maps.clone(),
            codecs: opts.codecs.clone(),
            icc: RefCell::default(),
            images: RefCell::default(),
            contents: RefCell::default(),
            placed_images: Vec::new(),
            balanced: Vec::new(),
            fonts: Vec::new(),
            crypt: None,
            stamp: next_stamp(),
            last_save: RefCell::new(None),
            partial: None,
            history: None,
        }
    }

    /// Ok when the trailer's /Root resolves to a dictionary. With
    /// `pages`, an indirect catalog /Pages must also resolve to a
    /// dictionary: when it doesn't, the loaded xref usually lost part of an
    /// update chain (e.g. a damaged /Prev), and a scan can find the tree.
    pub(crate) fn catalog_check(&self, pages: bool) -> Result<()> {
        let cat = match self.xref.root() {
            Some(id) => self.get(id)?.as_dict(),
            None => None,
        };
        let Some(cat) = cat else {
            return Err(Error::new(
                ErrorKind::Xref,
                "trailer /Root does not resolve to a catalog dictionary",
            ));
        };
        if pages
            && let Some(Object::Ref(p)) = cat.get(b"Pages")
            && self.get(*p)?.as_dict().is_none()
        {
            return Err(Error::new(
                ErrorKind::Xref,
                "catalog /Pages does not resolve to a dictionary",
            ));
        }
        Ok(())
    }

    /// A new document with no source bytes and an empty catalog and page
    /// tree, both in the overlay (objects 1 and 2).
    pub fn empty(opts: OpenOptions) -> Document {
        let mut trailer = Dict::new();
        trailer.insert(Name::from("Root"), Object::Ref(ObjId::new(1, 0)));
        let mut doc = Document {
            data: Arc::new(Vec::new()),
            xref: Xref {
                entries: BTreeMap::new(),
                trailer,
                reconstructed: false,
                header_offset: 0,
                synthetic_root: None,
                pages_root: None,
                pending_objstms: Vec::new(),
            },
            diag: RefCell::new(Diagnostics::new(
                opts.strict,
                opts.limits.max_warnings_per_code,
            )),
            missing_glyphs: RefCell::default(),
            strict: opts.strict,
            limits: opts.limits,
            slots: Vec::new(),
            dense_base: None,
            all_gen_zero: true,
            cells: Vec::new(),
            in_progress: RefCell::new(BTreeSet::new()),
            expanded: RefCell::new(BTreeSet::new()),
            depth: Cell::new(0),
            decoded_total: Cell::new(0),
            work: Cell::new(0),
            work_extra: Cell::new(0),
            excused: Cell::new(0),
            page_work: RefCell::default(),
            file_work: Cell::new(0),
            on_page: Cell::new(None),
            page_room: Cell::new(u64::MAX),
            added: 0,
            endstream: EndstreamMemo::default(),
            op_depth: Cell::new(0),
            overlay: BTreeMap::new(),
            next_num: 3,
            page_tree: RefCell::default(),
            form: RefCell::default(),
            struct_index: OnceCell::new(),
            struct_merged: Cell::new(false),
            to_unicode: RefCell::default(),
            walk_fonts: RefCell::default(),
            glyph_text: RefCell::default(),
            cid_maps: opts.cid_maps,
            codecs: opts.codecs,
            icc: RefCell::default(),
            images: RefCell::default(),
            contents: RefCell::default(),
            placed_images: Vec::new(),
            balanced: Vec::new(),
            fonts: Vec::new(),
            crypt: None,
            stamp: next_stamp(),
            last_save: RefCell::new(None),
            partial: None,
            history: None,
        };
        let mut cat = Dict::new();
        cat.insert(Name::from("Type"), Object::Name(Name::from("Catalog")));
        cat.insert(Name::from("Pages"), Object::Ref(ObjId::new(2, 0)));
        let mut pages = Dict::new();
        pages.insert(Name::from("Type"), Object::Name(Name::from("Pages")));
        pages.insert(Name::from("Kids"), Object::Array(Vec::new()));
        pages.insert(Name::from("Count"), Object::Integer(0));
        doc.overlay.insert(1, Object::Dict(cat));
        doc.overlay.insert(2, Object::Dict(pages));
        doc
    }

    /// What the most recent successful save of this document wrote (D212):
    /// `None` before any save. A save that fails leaves it as it was.
    pub fn last_save_report(&self) -> Option<crate::writer::SaveReport> {
        self.last_save.borrow().clone()
    }

    /// The trailer, for documents being built (e.g. setting `/Info`, `/ID`).
    pub fn trailer_mut(&mut self) -> &mut Dict {
        self.reset_caches();
        if let Some(h) = &mut self.history {
            h.trailer(&self.xref.trailer);
        }
        &mut self.xref.trailer
    }

    /// Forget everything kept from the objects, for a change that could be
    /// anywhere.
    fn reset_caches(&mut self) {
        self.page_tree = RefCell::default();
        self.form = RefCell::default();
        self.struct_index = OnceCell::new();
        self.to_unicode.get_mut().clear();
        self.walk_fonts.get_mut().clear();
        self.glyph_text.get_mut().clear();
        self.icc.get_mut().clear();
        *self.images.get_mut() = crate::render::ImageCache::default();
        *self.contents.get_mut() = crate::render::ContentCache::default();
        self.balanced.clear();
        self.stamp = next_stamp();
    }

    /// Put `obj` in the overlay, noting for undo what it replaces.
    fn put(&mut self, num: u32, obj: Object) {
        // New data gives the pages more room, as a saved file would.
        if let Object::Stream(s) = &obj {
            let len = match &s.data {
                StreamData::Owned { bytes, .. } => bytes.len(),
                StreamData::Shared { len, .. } => *len,
                StreamData::Raw { .. } => 0,
            };
            self.added = self.added.saturating_add(len as u64);
        }
        let old = self.overlay.insert(num, obj);
        if let Some(h) = &mut self.history {
            h.object(num, old);
        }
    }

    /// The source bytes.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn xref(&self) -> &Xref {
        &self.xref
    }

    pub fn trailer(&self) -> &Dict {
        &self.xref.trailer
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn is_strict(&self) -> bool {
        self.strict
    }

    /// The catalog dictionary (checked at open).
    pub fn catalog(&self) -> Result<&Dict> {
        let id = self
            .xref
            .root()
            .ok_or_else(|| Error::new(ErrorKind::Xref, "trailer has no /Root"))?;
        self.get(id)?
            .as_dict()
            .ok_or_else(|| Error::new(ErrorKind::Xref, "catalog is not a dictionary").in_obj(id))
    }

    /// Warnings collected so far (a snapshot).
    pub fn warnings(&self) -> Vec<Warning> {
        self.diag.borrow().warnings().to_vec()
    }

    /// Total occurrences per warning code, including suppressed ones.
    pub fn warning_counts(&self) -> BTreeMap<WarningCode, usize> {
        self.diag.borrow().counts().clone()
    }

    /// The generation of object `num` if it exists (a file entry that is
    /// not free, or an edit), as [`Document::object_ids`] lists it.
    pub fn generation(&self, num: u32) -> Option<u16> {
        match self.xref.get(num) {
            Some(XrefEntry::InUse { generation, .. }) => Some(generation),
            Some(XrefEntry::Compressed { .. }) => Some(0),
            _ => self.overlay.contains_key(&num).then_some(0),
        }
    }

    /// Every object number that exists (file entries that are not free,
    /// plus overlay objects), ascending.
    pub fn object_ids(&self) -> Vec<ObjId> {
        // Both are ascending: merge them (a file entry's generation wins).
        let mut file = self
            .xref
            .entries
            .iter()
            .filter_map(|(num, e)| match e {
                XrefEntry::Free => None,
                XrefEntry::InUse { generation, .. } => Some((*num, *generation)),
                XrefEntry::Compressed { .. } => Some((*num, 0)),
            })
            .peekable();
        let mut over = self.overlay.keys().copied().peekable();
        let mut out = Vec::new();
        loop {
            let id = match (file.peek().copied(), over.peek().copied()) {
                (Some((f, g)), Some(o)) if f <= o => {
                    file.next();
                    if f == o {
                        over.next();
                    }
                    ObjId::new(f, g)
                }
                (_, Some(o)) => {
                    over.next();
                    ObjId::new(o, 0)
                }
                (Some((f, g)), None) => {
                    file.next();
                    ObjId::new(f, g)
                }
                (None, None) => break,
            };
            out.push(id);
        }
        out
    }

    /// Get an indirect object. Missing and free objects are `Null` (ISO
    /// 32000-1 §7.3.10). Lenient mode turns unreadable objects into `Null`
    /// with a warning; limits and strict-mode escalations are errors.
    pub fn get(&self, id: ObjId) -> Result<&Object> {
        if let Some(obj) = self.overlay.get(&id.num) {
            return Ok(obj);
        }
        let Some(cell) = self.cell(id.num) else {
            if let Some(p) = &self.partial {
                p.not_listed(id.num, self.data.len());
            }
            return Ok(&NULL);
        };
        if let Some(obj) = cell.get() {
            self.check_generation(id)?;
            return Ok(obj);
        }
        if self.in_progress.borrow().contains(&id.num) {
            return Err(
                Error::new(ErrorKind::Syntax, "reference cycle while resolving")
                    .with_code(WarningCode::ReferenceCycle)
                    .in_obj(id),
            );
        }
        self.check_generation(id)?;

        let depth = self.depth.get();
        if depth >= self.limits.max_resolve_depth {
            return Err(Error::limit(
                LimitKind::ResolveDepth,
                format!(
                    "more than {} nested object loads",
                    self.limits.max_resolve_depth
                ),
            )
            .in_obj(id));
        }
        self.depth.set(depth.saturating_add(1));
        self.in_progress.borrow_mut().insert(id.num);
        let wanted = self.partial.as_ref().map(|p| p.hits());
        let loaded = self.load(id.num);
        self.in_progress.borrow_mut().remove(&id.num);
        self.depth.set(depth);
        // Bytes it needed have not arrived: null for now, nothing kept.
        if wanted != self.partial.as_ref().map(|p| p.hits()) {
            return Ok(&NULL);
        }

        let obj = match loaded {
            Ok(obj) => obj,
            Err(e) if self.recoverable(&e) => {
                self.warn(Warning {
                    obj: Some(id),
                    ..Warning::new(WarningCode::UnreadableObject, 0, e.message().to_owned())
                })?;
                Object::Null
            }
            Err(e) => return Err(e),
        };
        // `load` may have filled this cell itself (object-stream expansion).
        Ok(cell.get_or_init(|| obj))
    }

    /// Follow references from `obj` until a direct object is reached.
    pub fn resolve<'a>(&'a self, obj: &'a Object) -> Result<&'a Object> {
        self.resolve_via(obj, &mut BTreeSet::new())
    }

    /// [`Document::resolve`], noting in `seen` (empty) each reference it
    /// follows.
    pub(crate) fn resolve_via<'a>(
        &'a self,
        obj: &'a Object,
        seen: &mut BTreeSet<ObjId>,
    ) -> Result<&'a Object> {
        let mut cur = obj;
        while let Object::Ref(id) = cur {
            if !seen.insert(*id) {
                return Err(Error::new(ErrorKind::Syntax, "reference chain loops")
                    .with_code(WarningCode::ReferenceCycle)
                    .in_obj(*id));
            }
            if seen.len() > self.limits.max_resolve_depth as usize {
                return Err(
                    Error::limit(LimitKind::ResolveDepth, "reference chain too long").in_obj(*id),
                );
            }
            cur = self.get(*id)?;
        }
        Ok(cur)
    }

    /// Look up `key` in `dict` and resolve it. Absent keys are `Null`.
    pub fn get_key<'a>(&'a self, dict: &'a Dict, key: &[u8]) -> Result<&'a Object> {
        match dict.get(key) {
            Some(o) => self.resolve(o),
            None => Ok(&NULL),
        }
    }

    /// The stream's encoded bytes.
    pub fn raw<'a>(&'a self, stream: &'a Stream) -> Result<&'a [u8]> {
        match &stream.data {
            StreamData::Owned { bytes, .. } => Ok(bytes),
            StreamData::Raw { offset, len } => {
                // Present in a partial document too: the parse that found it
                // saw no further than the bytes that had arrived.
                debug_assert!(self.partial.as_ref().is_none_or(|p| p.has(*offset, *len)));
                offset
                    .checked_add(*len)
                    .and_then(|end| self.data.get(*offset..end))
                    .ok_or_else(|| Error::new(ErrorKind::Internal, "stream data out of bounds"))
            }
            StreamData::Shared { buf, offset, len } => offset
                .checked_add(*len)
                .and_then(|end| buf.0.get(*offset..end))
                .ok_or_else(|| Error::new(ErrorKind::Internal, "stream data out of bounds")),
        }
    }

    /// The source bytes, for streams that share them (#53).
    pub(crate) fn shared_data(&self) -> crate::object::SharedBuf {
        crate::object::SharedBuf(Arc::clone(&self.data))
    }

    /// Decode a stream (uncached), counting toward the per-stream and
    /// per-document decode limits (D10, D14).
    pub fn decoded(&self, stream: &Stream) -> Result<Vec<u8>> {
        if let StreamData::Owned {
            bytes,
            encoded: false,
        } = &stream.data
        {
            return Ok(bytes.clone());
        }
        let raw = self.raw(stream)?;
        let offset = match stream.data {
            StreamData::Raw { offset, .. } => offset,
            // Offsets in warnings refer to this document's bytes.
            StreamData::Owned { .. } | StreamData::Shared { .. } => 0,
        };
        self.decode_bytes(raw, &stream.dict, offset)
    }

    /// [`Document::decoded`] as an operation of its own, with the whole
    /// `Limits::max_total_decoded` budget (D140): for bindings reading one
    /// stream at a time (D143).
    pub fn decoded_alone(&self, stream: &Stream) -> Result<Vec<u8>> {
        let _op = self.operation();
        self.decoded(stream)
    }

    /// Start one operation (a save, image jobs, a render or a text
    /// extraction): the outermost one gets the whole
    /// `Limits::max_total_decoded` budget again, so a save's output never
    /// depends on what was done to the document before it (D140, #209).
    /// Nested operations share their outer one's budget. `Limits::max_work`
    /// starts afresh with it, though what its pages use also counts toward
    /// what the file's pages may use together.
    pub(crate) fn operation(&self) -> Operation<'_> {
        if self.op_depth.get() == 0 {
            self.decoded_total.set(0);
            self.reset_work();
        }
        self.op_depth.set(self.op_depth.get().saturating_add(1));
        Operation(self)
    }

    /// [`Document::operation`] around an edit, which needs the document
    /// itself and so can't hold the guard.
    pub(crate) fn in_operation<T>(&mut self, f: impl FnOnce(&mut Document) -> T) -> T {
        std::mem::forget(self.operation());
        let out = f(self);
        self.end_operation();
        out
    }

    #[inline(never)]
    fn end_operation(&self) {
        let depth = self.op_depth.get().saturating_sub(1);
        self.op_depth.set(depth);
        if depth == 0 {
            self.settle();
        }
    }

    /// The running operation is now on page `id`, or another owner of
    /// content, until it ends or calls [`Document::reset_work`]. Does nothing
    /// if it is on one already: what it reads of others counts for the first.
    /// The page may use what it has used before, and what is left of the
    /// file's limit.
    #[inline(never)]
    pub(crate) fn start_page(&self, id: ObjId) {
        if self.on_page.get().is_some() {
            return;
        }
        let before = work::kept(self.page_work.borrow().get(&id).copied().unwrap_or(0));
        let left = self.file_limit().saturating_sub(self.file_work.get());
        self.on_page.set(Some(id));
        self.page_room.set(before.saturating_add(left));
    }

    /// Count what the operation did on its page, if it is on one.
    // Called when an operation is dropped: it must not panic.
    #[inline(never)]
    pub(crate) fn settle(&self) {
        let Some(id) = self.on_page.take() else {
            return;
        };
        let excused = self.excused.get();
        let room = self.page_room.replace(u64::MAX);
        // A page that charged `u64::MAX` counts as one operation at most.
        let cap = room.min(self.operation_limit().saturating_sub(excused));
        let net = self.work.get().saturating_sub(excused).min(cap);
        if let Ok(mut pages) = self.page_work.try_borrow_mut() {
            let most = pages.entry(id).or_insert(0);
            let before = work::kept(*most);
            // Rounded up, so that an operation that passed fits again.
            let net = usize::try_from(net.div_ceil(work::KEPT_UNIT)).unwrap_or(usize::MAX);
            *most = net.max(*most);
            let more = work::kept(*most).saturating_sub(before);
            self.file_work
                .set(self.file_work.get().saturating_add(more));
        }
    }

    /// What the document's pages may use together.
    fn file_limit(&self) -> u64 {
        let bytes = (self.data.len() as u64).saturating_add(self.added);
        self.limits
            .max_work
            .saturating_mul(work::FILE_OPERATIONS)
            .saturating_add(bytes.saturating_mul(work::WORK_PER_BYTE))
    }

    /// Count `units` of work, failing once the operation is over its limit,
    /// and from then on until it ends: an error something swallows comes
    /// back at the next call.
    // Not inlined, here and below: its many callers would each hold a copy.
    #[inline(never)]
    pub(crate) fn spend(&self, units: u64) -> Result<()> {
        self.work.set(self.work.get().saturating_add(units));
        self.check_work()
    }

    /// The error [`Document::spend`] gave, if it has.
    #[inline(never)]
    pub(crate) fn check_work(&self) -> Result<()> {
        if self.work.get() > self.work_limit() {
            return Err(self.over_work());
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn over_work(&self) -> Error {
        let limit = self.work_limit();
        let message = if limit < self.operation_limit() {
            format!(
                "the file's pages need more than the work limit of {} units",
                self.file_limit()
            )
        } else {
            format!("operation needs more than the work limit of {limit} units")
        };
        Error::limit(LimitKind::Work, message)
    }

    fn operation_limit(&self) -> u64 {
        self.limits.max_work.saturating_add(self.work_extra.get())
    }

    /// The operation's limit, or what is left for its page if that is less.
    fn work_limit(&self) -> u64 {
        let page = self.page_room.get().saturating_add(self.excused.get());
        self.operation_limit().min(page)
    }

    /// What [`Document::spend`] can still count without failing.
    pub(crate) fn work_left(&self) -> u64 {
        self.work_limit().saturating_sub(self.work.get())
    }

    /// Raise this operation's limit for an output of `pixels` pixels.
    pub(crate) fn allow_pixels(&self, pixels: u64) {
        let extra = pixels.saturating_mul(work::WORK_PER_PIXEL);
        self.work_extra
            .set(self.work_extra.get().saturating_add(extra));
    }

    /// [`Document::allow_pixels`] for a render's own pixels, part of which
    /// its page's count leaves out.
    pub(crate) fn allow_render(&self, pixels: u64) {
        self.allow_pixels(pixels);
        let excused = pixels.saturating_mul(work::EXCUSED_PER_PIXEL);
        self.excused.set(excused);
    }

    /// Start the work count afresh: for operations that go through many
    /// pages, each with its own limit, within what the file's pages may use
    /// together. The page just left is counted.
    pub(crate) fn reset_work(&self) {
        self.settle();
        self.work.set(0);
        self.work_extra.set(0);
        self.excused.set(0);
    }

    /// Decode `raw` by the filters `dict` lists, under the same limits as
    /// [`Document::decoded`]. Image code uses it for inline images and for
    /// the filters ahead of an image codec.
    pub(crate) fn decode_bytes(&self, raw: &[u8], dict: &Dict, offset: usize) -> Result<Vec<u8>> {
        self.decode_checked(raw, dict, offset, false)
    }

    /// [`Document::decode_bytes`], failing where lenient decoding would
    /// recover, as [`Document::decoded_whole`] does.
    pub(crate) fn decode_bytes_whole(&self, raw: &[u8], dict: &Dict) -> Result<Vec<u8>> {
        self.decode_checked(raw, dict, 0, true)
    }

    /// [`Document::decoded`], failing where lenient decoding would recover
    /// (damaged data, a filter it can't apply), so the result is the whole
    /// stream (D142).
    pub(crate) fn decoded_whole(&self, stream: &Stream) -> Result<Vec<u8>> {
        if let StreamData::Owned {
            bytes,
            encoded: false,
        } = &stream.data
        {
            return Ok(bytes.clone());
        }
        let raw = self.raw(stream)?;
        let offset = match stream.data {
            StreamData::Raw { offset, .. } => offset,
            StreamData::Owned { .. } | StreamData::Shared { .. } => 0,
        };
        self.decode_checked(raw, &stream.dict, offset, true)
    }

    fn decode_checked(
        &self,
        raw: &[u8],
        dict: &Dict,
        offset: usize,
        whole: bool,
    ) -> Result<Vec<u8>> {
        // First: what this loads counts against the budget too.
        let dict = self.direct_filters(dict)?;
        let remaining = self
            .limits
            .max_total_decoded
            .saturating_sub(self.decoded_total.get());
        let per_stream = self.limits.max_stream_decoded;
        let cap = per_stream.min(remaining);
        let mut local = self.local_diag();
        let mut res = filters::decode(raw, &dict, cap, offset, &mut local);
        if whole && res.is_ok() && local.counts().keys().any(|c| !c.is_notice()) {
            res = Err(Error::new(ErrorKind::Syntax, "stream data is damaged"));
        }
        self.diag.borrow_mut().merge(local);
        // Inflating is work, also when the result is then refused for being
        // too large; the next `spend` fails when this one does.
        let made = match &res {
            Ok(out) => out.len() as u64,
            Err(e) if e.kind == ErrorKind::Limit(LimitKind::StreamDecoded) => cap,
            Err(_) => 0,
        };
        let _ = self.spend(made / 2);
        // Unfiltered data is not capped by the filter chain; check here.
        let res = res.and_then(|out| {
            if u64::try_from(out.len()).unwrap_or(u64::MAX) > cap {
                Err(Error::limit(
                    LimitKind::StreamDecoded,
                    format!("stream decodes to more than {cap} bytes"),
                )
                .at(offset))
            } else {
                Ok(out)
            }
        });
        let out = match res {
            Ok(out) => out,
            Err(e)
                if e.kind == ErrorKind::Limit(LimitKind::StreamDecoded)
                    && remaining < per_stream =>
            {
                return Err(Error::limit(
                    LimitKind::TotalDecoded,
                    format!(
                        "operation decodes more than {} bytes",
                        self.limits.max_total_decoded
                    ),
                )
                .at(offset));
            }
            Err(e) => return Err(e),
        };
        self.decoded_total.set(
            self.decoded_total
                .get()
                .saturating_add(u64::try_from(out.len()).unwrap_or(u64::MAX)),
        );
        Ok(out)
    }

    /// `dict`'s filter entries made direct (ISO 32000-1 §7.3.10), for
    /// [`filters::decode`], which sees only the dictionary. `dict` itself
    /// when they hold no reference, as is nearly always so.
    fn direct_filters<'a>(&self, dict: &'a Dict) -> Result<Cow<'a, Dict>> {
        let entry = |full: &'static [u8], short: &'static [u8]| {
            let of = |key: &'static [u8]| dict.get(key).map(|v| (key, v));
            of(full).or_else(|| of(short))
        };
        let entries = [entry(b"Filter", b"F"), entry(b"DecodeParms", b"DP")];
        if !entries.iter().flatten().any(|(_, v)| holds_ref(v, true)) {
            return Ok(Cow::Borrowed(dict));
        }
        let wanted = self.partial.as_ref().map(|p| p.hits());
        let mut out = Dict::new();
        for (key, value) in entries.into_iter().flatten() {
            out.insert(Name::new(key), self.direct_filter(value, true)?);
        }
        // Decoding by what reads as null for now would give wrong data, which
        // an expanded object stream would keep.
        if wanted != self.partial.as_ref().map(|p| p.hits()) {
            return Err(Error::new(
                ErrorKind::Syntax,
                "filter parameters have not arrived",
            ));
        }
        Ok(Cow::Owned(out))
    }

    /// One `/Filter` or `/DecodeParms` value, or with `array` false one of
    /// its array elements, resolved. Only what decoding reads is copied, so
    /// that many references to one large object don't multiply it.
    fn direct_filter(&self, value: &Object, array: bool) -> Result<Object> {
        Ok(match self.resolve(value)? {
            Object::Null => Object::Null,
            // No filter's name is longer.
            Object::Name(n) if n.as_bytes().len() <= 15 => Object::Name(n.clone()),
            Object::Array(a) if array => Object::Array(
                a.iter()
                    .map(|o| self.direct_filter(o, false))
                    .collect::<Result<_>>()?,
            ),
            Object::Dict(d) => {
                let mut out = Dict::new();
                // The parameters `filters::decode` reads, all integers.
                for key in [
                    &b"Predictor"[..],
                    b"Colors",
                    b"BitsPerComponent",
                    b"Columns",
                    b"EarlyChange",
                ] {
                    if let Some(v) = d.get(key)
                        && let &Object::Integer(i) = self.resolve(v)?
                    {
                        out.insert(Name::new(key), Object::Integer(i));
                    }
                }
                Object::Dict(out)
            }
            _ => value.clone(),
        })
    }

    /// The cache cell of object `num`, if the xref has it.
    #[inline]
    fn cell(&self, num: u32) -> Option<&OnceCell<Object>> {
        let i = match self.dense_base {
            Some(base) => num.checked_sub(base)? as usize,
            None => self.slots.binary_search(&num).ok()?,
        };
        self.cells.get(i)
    }

    /// Write back an edited catalog: in place when `/Root` is a reference,
    /// else into the trailer.
    #[inline(never)]
    pub(crate) fn set_catalog(&mut self, cat: Dict) {
        match self.trailer().get(b"Root") {
            Some(Object::Ref(id)) => {
                let id = *id;
                self.set(id, Object::Dict(cat));
            }
            _ => {
                self.trailer_mut()
                    .insert(Name::from("Root"), Object::Dict(cat));
            }
        }
    }

    /// Replace (or create) an object in the overlay without resetting caches.
    /// Only for populating a fresh document that has no populated caches yet.
    pub(crate) fn set_raw(&mut self, id: ObjId, obj: Object) {
        self.balanced.clear();
        if id.num >= self.next_num {
            self.next_num = id.num.saturating_add(1);
        }
        self.forget_sources(Some(id.num));
        self.put(id.num, obj);
    }

    /// Add a new object without resetting caches (for a fresh document under
    /// construction, e.g. merge).
    pub(crate) fn add_raw(&mut self, obj: Object) -> Result<ObjId> {
        let id = self.reserve()?;
        self.put(id.num, obj);
        Ok(id)
    }

    /// Take the next object number without storing an object, so that one
    /// filled with [`Document::set_raw`] later is inserted once. Until then
    /// it reads as null, like any number the document doesn't have. Only for
    /// a fresh document, as `add_raw`.
    pub(crate) fn reserve(&mut self) -> Result<ObjId> {
        let num = self.next_num;
        if num == u32::MAX || u64::from(num) >= self.limits.max_objects {
            return Err(Error::limit(
                LimitKind::ObjectCount,
                "no object numbers left",
            ));
        }
        self.next_num = num.saturating_add(1);
        self.balanced.clear();
        Ok(ObjId::new(num, 0))
    }

    /// Replace (or create) an object in the overlay.
    pub fn set(&mut self, id: ObjId, obj: Object) {
        self.tree_before_set(id, &obj);
        self.form_before_set(id, &obj);
        self.struct_index = OnceCell::new();
        self.to_unicode.get_mut().clear();
        self.walk_fonts.get_mut().clear();
        self.glyph_text.get_mut().clear();
        self.icc.get_mut().clear();
        *self.images.get_mut() = crate::render::ImageCache::default();
        *self.contents.get_mut() = crate::render::ContentCache::default();
        self.balanced.clear();
        self.stamp = next_stamp();
        if id.num >= self.next_num {
            self.next_num = id.num.saturating_add(1);
        }
        self.forget_sources(Some(id.num));
        self.put(id.num, obj);
    }

    /// Add a new object; its number follows trailer `/Size` and every
    /// existing number. Generation is 0.
    pub fn add(&mut self, obj: Object) -> Result<ObjId> {
        self.page_tree.get_mut().before_add(&obj);
        self.struct_index = OnceCell::new();
        self.to_unicode.get_mut().clear();
        self.walk_fonts.get_mut().clear();
        self.glyph_text.get_mut().clear();
        self.icc.get_mut().clear();
        *self.images.get_mut() = crate::render::ImageCache::default();
        *self.contents.get_mut() = crate::render::ContentCache::default();
        self.balanced.clear();
        self.stamp = next_stamp();
        let num = self.next_num;
        if num == u32::MAX || u64::from(num) >= self.limits.max_objects {
            return Err(Error::limit(
                LimitKind::ObjectCount,
                "no object numbers left",
            ));
        }
        self.next_num = num.saturating_add(1);
        self.put(num, obj);
        Ok(ObjId::new(num, 0))
    }

    /// The edit overlay: changed and new objects (the dirty set).
    pub fn overlay(&self) -> &BTreeMap<u32, Object> {
        &self.overlay
    }

    /// The overlay and next object number, to undo edits made only for
    /// one save (signing, D38).
    pub(crate) fn snapshot(&self) -> (BTreeMap<u32, Object>, u32) {
        (self.overlay.clone(), self.next_num)
    }

    pub(crate) fn restore(&mut self, snap: (BTreeMap<u32, Object>, u32)) {
        self.reset_caches();
        self.forget_sources(None);
        self.overlay = snap.0;
        self.next_num = snap.1;
    }

    /// Exchange the values `step` holds with the current ones: undo or redo.
    pub(crate) fn swap_step(&mut self, step: &mut Step) {
        step.swap(&mut self.overlay, &mut self.xref.trailer);
        self.reset_caches();
        self.forget_sources(None);
    }

    /// The number the next [`Document::add`] will use.
    pub fn next_object_number(&self) -> u32 {
        self.next_num
    }

    // ---- internals -------------------------------------------------------

    /// The document's warnings, for save (D275).
    pub(crate) fn diag(&self) -> &RefCell<Diagnostics> {
        &self.diag
    }

    /// A save of this document, given pages of `src`, mends what a save of
    /// `src` would (D275).
    pub(crate) fn inherit_damage(&mut self, src: &Document) {
        self.diag.get_mut().damaged |= src.diag.try_borrow().is_ok_and(|d| d.damaged);
    }

    pub(crate) fn local_diag(&self) -> Diagnostics {
        Diagnostics::new(self.strict, self.limits.max_warnings_per_code)
    }

    pub(crate) fn warn(&self, w: Warning) -> Result<()> {
        self.diag.borrow_mut().warn(w)
    }

    /// Record a notice that may be raised again (by a later render, say),
    /// unless it is already there.
    pub(crate) fn notice_once(&self, w: Warning) {
        let mut diag = self.diag.borrow_mut();
        let seen = diag
            .warnings()
            .iter()
            .any(|x| x.code == w.code && x.msg == w.msg);
        if !seen {
            // Notices never fail, even in strict mode.
            let _ = diag.warn(w);
        }
    }

    /// Add to [`Document::take_missing_glyphs`]' list.
    pub(crate) fn want_glyph(&self, entry: u32) {
        let mut v = self.missing_glyphs.borrow_mut();
        // Bounded: the input chooses the characters.
        if let Err(at) = v.binary_search(&entry)
            && v.len() < 1024
        {
            v.insert(at, entry);
        }
    }

    /// What renders since the last call lacked a substitute font for, and
    /// forget it. Each entry is `slot << 16 | (Unicode >> 6)`: the position
    /// in [`FontSlot::all`](crate::FontSlot::all) of the slot a font that
    /// isn't embedded asks for, and the block of 64 characters of one it
    /// showed that no face had, or that another slot's face stood in for.
    /// A [`RenderCache`](crate::RenderCache) keeps glyphs, which aren't
    /// reported again until it is cleared.
    pub fn take_missing_glyphs(&self) -> Vec<u32> {
        self.missing_glyphs.take()
    }

    /// Lenient mode recovers from everything except limits, unsupported
    /// features, encryption and strict escalations.
    fn recoverable(&self, e: &Error) -> bool {
        !self.strict && e.code.is_none() && matches!(e.kind, ErrorKind::Syntax | ErrorKind::Xref)
    }

    #[inline]
    fn check_generation(&self, id: ObjId) -> Result<()> {
        if id.generation == 0 && self.all_gen_zero {
            return Ok(());
        }
        let expected = match self.xref.get(id.num) {
            Some(XrefEntry::InUse { generation, .. }) => generation,
            Some(XrefEntry::Compressed { .. }) => 0,
            _ => return Ok(()),
        };
        if expected != id.generation {
            self.warn(Warning {
                obj: Some(id),
                ..Warning::new(
                    WarningCode::GenerationMismatch,
                    0,
                    format!(
                        "reference has generation {}; xref says {expected}",
                        id.generation
                    ),
                )
            })?;
        }
        Ok(())
    }

    /// Parse object `num` from the file (or its object stream). For an
    /// object-stream member the cell is filled directly and `Null` is
    /// returned; only [`Document::get`] may call this.
    fn load(&self, num: u32) -> Result<Object> {
        match self.xref.get(num) {
            None | Some(XrefEntry::Free) => Ok(Object::Null),
            Some(XrefEntry::InUse { offset, .. }) => self.load_at(num, offset),
            Some(XrefEntry::Compressed { stream, index }) => {
                self.expand_objstm(stream)?;
                // Expansion filled the cell in place; the caller's
                // `get_or_init` keeps that value, so no copy is returned.
                let filled = self.cell(num).is_some_and(|c| c.get().is_some());
                if filled {
                    Ok(Object::Null)
                } else {
                    Err(Error::syntax(
                        format!(
                            "object {num} not found at index {index} of object stream {stream}"
                        ),
                        0,
                    )
                    .in_obj(ObjId::new(num, 0)))
                }
            }
        }
    }

    fn load_at(&self, num: u32, offset: usize) -> Result<Object> {
        let first = self.load_at_exact(num, offset);
        // Junk before `%PDF-`: some writers count offsets from the header.
        let shift = self.xref.header_offset;
        if first.is_err()
            && shift > 0
            && !self.strict
            && let Some(shifted) = offset.checked_add(shift)
            && let Ok(obj) = self.load_at_exact(num, shifted)
        {
            return Ok(obj);
        }
        first
    }

    fn load_at_exact(&self, num: u32, offset: usize) -> Result<Object> {
        let mut data = self.data.as_slice();
        if let Some(p) = &self.partial {
            match p.object_view(data, offset) {
                Some(view) => data = view,
                None => return Ok(Object::Null),
            }
        }
        let wanted = self.partial.as_ref().map(|p| p.hits());
        let mut local = self.local_diag();
        // An indirect /Length is resolved through the document; if that
        // object is already being loaded (a cycle) or unreadable, the parser
        // falls back to scanning for `endstream`.
        let mut length = |r: ObjId| -> Option<i64> {
            if self.in_progress.borrow().contains(&r.num) {
                return None;
            }
            self.get(r).ok().and_then(Object::as_integer)
        };
        let mut parser = Parser::new(data, &self.limits, &mut local);
        // A partial document's bytes are only partly there.
        if self.partial.is_none() {
            parser = parser.remember(&self.endstream);
        }
        let res = parser.parse_indirect(offset, &mut length);
        if let Some(p) = &self.partial
            && (wanted != Some(p.hits())
                || ((res.is_err() || local.damaged)
                    && p.cut_short(self.data.len(), offset, data.len())))
        {
            return Ok(Object::Null);
        }
        self.diag.borrow_mut().merge(local);
        let (id, obj) = res?;
        let obj = match &self.crypt {
            Some(c) => c.decrypt_object(id, obj, &self.data),
            None => obj,
        };
        if id.num != num {
            return Err(Error::syntax(
                format!("xref points object {num} at object {}", id.num),
                offset,
            )
            .in_obj(ObjId::new(num, 0)));
        }
        Ok(obj)
    }

    /// Decode object stream `stream` once and fill the cells of every
    /// object whose newest xref entry points into it.
    fn expand_objstm(&self, stream: u32) -> Result<()> {
        if self.expanded.borrow().contains(&stream) {
            return Ok(());
        }
        self.expanded.borrow_mut().insert(stream);
        let res = self.expand_objstm_inner(stream);
        if res.is_err() {
            self.expanded.borrow_mut().remove(&stream);
        }
        res
    }

    fn expand_objstm_inner(&self, stream: u32) -> Result<()> {
        let sid = ObjId::new(stream, 0);
        let Object::Stream(s) = self.get(sid)? else {
            return Err(Error::syntax("object stream is not a stream", 0).in_obj(sid));
        };
        if s.dict.get(b"Type").and_then(Object::as_name) != Some(b"ObjStm") {
            self.warn(Warning {
                obj: Some(sid),
                ..Warning::new(
                    WarningCode::UnexpectedToken,
                    0,
                    "object stream lacks /Type /ObjStm",
                )
            })?;
        }
        // An object stream we cannot decode (unknown filter) hides its
        // objects; leniently they read as missing (`unreadable-object`, then
        // null) so the rest of the document still opens (D14).
        let decoded = match self.decoded(s) {
            Ok(d) => d,
            Err(e) if e.kind == ErrorKind::Unsupported && !self.strict => {
                return Err(Error::syntax(
                    format!("object stream {stream} cannot be decoded: {}", e.message()),
                    0,
                )
                .in_obj(sid));
            }
            Err(e) => return Err(e),
        };
        let mut local = self.local_diag();
        let res = self.fill_from_objstm(stream, &decoded, &s.dict, &mut local);
        self.diag.borrow_mut().merge(local);
        res
    }

    fn fill_from_objstm(
        &self,
        stream: u32,
        decoded: &[u8],
        dict: &Dict,
        diag: &mut Diagnostics,
    ) -> Result<()> {
        let header = objstm::read_header(decoded, dict, diag)?;
        for (index, entry) in header.iter().enumerate() {
            let wanted = matches!(
                self.xref.get(entry.num),
                Some(XrefEntry::Compressed { stream: s, index: i })
                    if s == stream && usize::try_from(i).ok() == Some(index)
            );
            let Some(cell) = self.cell(entry.num) else {
                continue;
            };
            if !wanted || cell.get().is_some() {
                continue;
            }
            let mut p = Parser::new(decoded, &self.limits, diag);
            p.set_pos(entry.offset);
            let obj = match p.parse_object() {
                Ok(obj) => obj,
                Err(e) if self.recoverable(&e) => {
                    diag.warn(Warning {
                        obj: Some(ObjId::new(entry.num, 0)),
                        ..Warning::new(
                            WarningCode::UnreadableObject,
                            entry.offset,
                            e.message().to_owned(),
                        )
                    })?;
                    Object::Null
                }
                Err(e) => return Err(e),
            };
            let _ = cell.set(obj);
        }
        Ok(())
    }
}

/// Whether a `/Filter` or `/DecodeParms` value, or with `array` false one of
/// its array elements, holds a reference where decoding would read it.
fn holds_ref(value: &Object, array: bool) -> bool {
    match value {
        Object::Ref(_) => true,
        Object::Array(a) => array && a.iter().any(|o| holds_ref(o, false)),
        Object::Dict(d) => d.iter().any(|(_, v)| matches!(v, Object::Ref(_))),
        _ => false,
    }
}

impl Document {
    /// The page tree, walked once and cached until the document changes.
    /// Warnings from the walk are reported on the first call only.
    /// The parsed `/ToUnicode` stream `id`, parsed once per document.
    pub(crate) fn to_unicode(&self, id: ObjId) -> Option<Arc<crate::unicode::ToUnicode>> {
        if let Some(t) = self.to_unicode.borrow().get(&id) {
            return Some(Arc::clone(t));
        }
        let Ok(Object::Stream(s)) = self.get(id) else {
            return None;
        };
        let parsed = Arc::new(crate::unicode::ToUnicode::parse(&self.decoded(s).ok()?));
        self.to_unicode.borrow_mut().insert(id, Arc::clone(&parsed));
        Some(parsed)
    }

    /// The font a content walk loaded for object `id`, kept for the next
    /// page (D202).
    pub(crate) fn walk_font(&self, id: ObjId) -> Option<Arc<crate::font::Font>> {
        self.walk_fonts.borrow().get(&id).cloned()
    }

    /// Keep `font` for later walks; at most [`WALK_FONTS`] of them.
    pub(crate) fn keep_walk_font(&self, id: ObjId, font: &Arc<crate::font::Font>) {
        let mut m = self.walk_fonts.borrow_mut();
        if m.len() >= WALK_FONTS {
            m.clear();
        }
        m.insert(id, Arc::clone(font));
    }

    /// The caller's CID → Unicode maps (#125, D107).
    pub(crate) fn codecs(&self) -> &crate::codecs::Codecs {
        &self.codecs
    }

    pub(crate) fn cid_maps(&self) -> &crate::unicode::CidMaps {
        &self.cid_maps
    }

    /// See the `stamp` field.
    pub(crate) fn stamp(&self) -> u64 {
        self.stamp
    }

    /// The ICC profile in stream `id` for an `n`-component colour space,
    /// parsed once per document (#119).
    pub(crate) fn icc_profile(
        &self,
        id: ObjId,
        n: usize,
    ) -> Option<Arc<crate::render::icc::Profile>> {
        if let Some(p) = self.icc.borrow().get(&id) {
            return p.clone().filter(|p| p.components() == n);
        }
        let parsed = match self.get(id) {
            Ok(Object::Stream(s)) => self
                .decoded(s)
                .ok()
                .and_then(|b| crate::render::icc::Profile::parse(&b))
                .map(Arc::new),
            _ => None,
        };
        self.icc.borrow_mut().insert(id, parsed.clone());
        parsed.filter(|p| p.components() == n)
    }

    /// The profile of the catalog's `/OutputIntents` (§14.11.5, D184): the
    /// first `DestOutputProfile` that parses and isn't sRGB (sRGB colours
    /// already are sRGB), parsed once per document.
    pub(crate) fn output_profile(&self) -> Option<Arc<crate::render::icc::Profile>> {
        // Object 0 is never a real object: its slot holds this answer.
        let key = ObjId::new(0, 0);
        if let Some(p) = self.icc.borrow().get(&key) {
            return p.clone();
        }
        let found = self.find_output_profile();
        self.icc.borrow_mut().insert(key, found.clone());
        found
    }

    fn find_output_profile(&self) -> Option<Arc<crate::render::icc::Profile>> {
        let cat = self.catalog().ok()?;
        let Ok(Object::Array(intents)) = self.get_key(cat, b"OutputIntents") else {
            return None;
        };
        intents.iter().find_map(|o| {
            let Ok(Object::Dict(d)) = self.resolve(o) else {
                return None;
            };
            let Some(Object::Ref(id)) = d.get(b"DestOutputProfile") else {
                return None;
            };
            let Ok(Object::Stream(s)) = self.get(*id) else {
                return None;
            };
            let n =
                usize::try_from(s.dict.get(b"N").and_then(crate::content::number)? as i64).ok()?;
            self.icc_profile(*id, n).filter(|p| !p.is_srgb())
        })
    }

    /// Glyph → text of the TrueType program in stream `id`, built once per
    /// document.
    pub(crate) fn glyph_text(&self, id: ObjId) -> Option<Arc<crate::unicode::GlyphText>> {
        if let Some(t) = self.glyph_text.borrow().get(&id) {
            return Some(Arc::clone(t));
        }
        let Ok(Object::Stream(s)) = self.get(id) else {
            return None;
        };
        let built = Arc::new(crate::unicode::GlyphText::build(&self.decoded(s).ok()?)?);
        self.glyph_text.borrow_mut().insert(id, Arc::clone(&built));
        Some(built)
    }

    pub fn page_tree(&self) -> Result<Arc<PageTree>> {
        if let Some(t) = self.kept_page_tree() {
            return Ok(t);
        }
        let t = Arc::new(self.walk_page_tree()?);
        *self.page_tree.borrow_mut() = crate::pagetree::KeptTree::new(&t);
        Ok(t)
    }
}

/// Ends a [`Document::operation`] when dropped.
pub(crate) struct Operation<'a>(&'a Document);

impl Drop for Operation<'_> {
    fn drop(&mut self) {
        self.0.end_operation();
    }
}

// At the end, so that builds without the feature stay the same bytes.
#[cfg(feature = "signatures")]
impl Document {
    /// `obj`, parsed from the file's bytes as `id`, decrypted as the
    /// document reads it.
    pub(crate) fn decrypted(&self, id: ObjId, obj: Object) -> Object {
        match &self.crypt {
            Some(c) => c.decrypt_object(id, obj, &self.data),
            None => obj,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reserved number holds nothing and reads as null until it is filled;
    /// later objects come after it.
    #[test]
    fn reserved_numbers_are_null_until_filled() {
        let mut d = Document::empty(OpenOptions::default());
        let (a, b) = (d.reserve().unwrap(), d.reserve().unwrap());
        let c = d.add_raw(Object::Integer(3)).unwrap();
        assert_eq!([a.num, b.num, c.num, d.next_object_number()], [3, 4, 5, 6]);
        assert_eq!(d.get(a).unwrap(), &Object::Null);
        assert!(!d.overlay().contains_key(&a.num));
        d.set_raw(b, Object::Integer(2));
        assert_eq!(d.get(b).unwrap(), &Object::Integer(2));
        assert_eq!(d.next_object_number(), 6);
        // A reference to a number never filled is written as null.
        d.trailer_mut().insert(Name::from("Info"), Object::Ref(a));
        let back =
            Document::open(d.save(&Default::default()).unwrap(), OpenOptions::default()).unwrap();
        assert!(back.trailer().get(b"Info").is_none());
    }

    #[test]
    fn reserving_stops_at_the_object_limit() {
        let mut d = Document::empty(OpenOptions {
            limits: Limits {
                max_objects: 4,
                ..Limits::default()
            },
            ..OpenOptions::default()
        });
        assert!(d.reserve().is_ok());
        assert!(d.reserve().is_err());
        assert_eq!(d.next_object_number(), 4);
    }
}
