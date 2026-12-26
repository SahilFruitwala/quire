//! TrueType subsetting that keeps glyph IDs (#56, D41), written from the
//! OpenType specification (table directory, `head`, `maxp`, `loca`, `glyf`,
//! `cmap`, `post`).
//!
//! Unused glyphs become empty and `loca` is rebuilt. Glyph IDs, `cmap`,
//! `hmtx` and `post` stay as they are, so nothing that refers to a glyph
//! (content streams, `/Widths`, `/W`, `CIDToGIDMap`) changes. Tables no PDF
//! renderer reads (OpenType layout, kerning, device metrics, signatures)
//! are dropped.

use std::collections::{BTreeMap, BTreeSet};

/// Tables a PDF renderer never reads: positions come from the content
/// stream, so layout and kerning are unused, and a changed font cannot keep
/// its signature.
const DROP: &[&[u8; 4]] = &[
    b"DSIG", b"GSUB", b"GPOS", b"GDEF", b"BASE", b"JSTF", b"MATH", b"kern", b"kerx", b"hdmx",
    b"VDMX", b"LTSH", b"PCLT", b"morx", b"mort", b"feat", b"trak", b"FFTM",
];

/// Deepest composite-glyph nesting followed.
const MAX_COMPOSITE_DEPTH: usize = 16;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// What a font is parsed for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// Subsetting a font a file holds.
    Subset,
    /// Embedding a new font, whose outlines may be CFF.
    Embed,
    /// Drawing: damage is tolerated.
    Draw,
}

/// A parsed TrueType (glyf-based) font program, or an OpenType font with CFF
/// outlines.
pub(crate) struct Font<'a> {
    data: &'a [u8],
    /// Where the table directory starts: 0, or a collection member's offset.
    header: usize,
    tables: BTreeMap<[u8; 4], &'a [u8]>,
    num_glyphs: u16,
    /// Glyph `g` spans `loca[g]..loca[g + 1]` in `glyf`. Empty in a font
    /// with CFF outlines.
    loca: Vec<u32>,
}

impl<'a> Font<'a> {
    /// `None` for anything but a well-formed glyf-based sfnt.
    pub(crate) fn parse(data: &'a [u8]) -> Option<Font<'a>> {
        Self::parse_with(data, 0, Use::Subset)
    }

    /// Like [`Font::parse`], for member `index` of a font collection
    /// (`ttcf`), and for fonts with CFF outlines too ([`Font::cff`]); a
    /// plain sfnt is member 0.
    pub(crate) fn parse_member(data: &'a [u8], index: u32) -> Option<Font<'a>> {
        if data.get(..4) != Some(b"ttcf") {
            return (index == 0)
                .then(|| Self::parse_with(data, 0, Use::Embed))
                .flatten();
        }
        if index >= u32_at(data, 8)? {
            return None;
        }
        let at = 12usize.checked_add(usize::try_from(index).ok()?.checked_mul(4)?)?;
        Self::parse_with(data, usize::try_from(u32_at(data, at)?).ok()?, Use::Embed)
    }

    /// Like [`Font::parse`], but for drawing: tables that overrun their
    /// headers are tolerated, and `loca` entries past `glyf` or out of
    /// order make those glyphs empty instead of rejecting the font.
    pub(crate) fn parse_lenient(data: &'a [u8]) -> Option<Font<'a>> {
        Self::parse_with(data, 0, Use::Draw)
    }

    fn parse_with(data: &'a [u8], header: usize, usage: Use) -> Option<Font<'a>> {
        let strict = usage != Use::Draw;
        let version = u32_at(data, header)?;
        let cff = usage == Use::Embed && version == u32::from_be_bytes(*b"OTTO");
        if !cff && version != 0x0001_0000 && version != u32::from_be_bytes(*b"true") {
            return None;
        }
        let n = usize::from(u16_at(data, header.checked_add(4)?)?);
        let mut tables = BTreeMap::new();
        for i in 0..n {
            let rec = header.checked_add(12)?.checked_add(i.checked_mul(16)?)?;
            let tag: [u8; 4] = data.get(rec..rec.checked_add(4)?)?.try_into().ok()?;
            let off = usize::try_from(u32_at(data, rec.checked_add(8)?)?).ok()?;
            let len = usize::try_from(u32_at(data, rec.checked_add(12)?)?).ok()?;
            let body = match data.get(off..off.checked_add(len)?) {
                Some(b) => b,
                // A table running past the end: keep what is there.
                None if !strict => data.get(off..).unwrap_or(&[]),
                None => return None,
            };
            if tables.insert(tag, body).is_some() && strict {
                return None;
            }
        }
        let head = *tables.get(b"head")?;
        let maxp = *tables.get(b"maxp")?;
        let (glyf, loca_raw): (&[u8], &[u8]) = if cff {
            tables.get(b"CFF ")?;
            (&[], &[])
        } else {
            (tables.get(b"glyf")?, tables.get(b"loca")?)
        };
        if head.len() < 54 {
            return None;
        }
        let long = match u16_at(head, 50)? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let num_glyphs = u16_at(maxp, 4)?;
        let count = if cff {
            0
        } else {
            usize::from(num_glyphs).checked_add(1)?
        };
        let mut loca = Vec::with_capacity(count);
        for i in 0..count {
            let v = if long {
                u32_at(loca_raw, i.checked_mul(4)?)?
            } else {
                u32::from(u16_at(loca_raw, i.checked_mul(2)?)?).checked_mul(2)?
            };
            if loca.last().is_some_and(|prev| v < *prev) || usize::try_from(v).ok()? > glyf.len() {
                if strict {
                    return None;
                }
                // Lenient: an empty glyph here.
                let prev = loca.last().copied().unwrap_or(0);
                loca.push(prev);
                continue;
            }
            loca.push(v);
        }
        let font = Font {
            data,
            header,
            tables,
            num_glyphs,
            loca,
        };
        // A table that reads past its own end makes viewers read whatever
        // follows it, which a rebuilt font changes: leave such fonts alone.
        (!strict || font.tables_consistent()).then_some(font)
    }

    /// The tables kept as they are must hold everything their headers
    /// promise.
    fn tables_consistent(&self) -> bool {
        let ng = usize::from(self.num_glyphs);
        let metrics = |hea: &[u8; 4], mtx: &[u8; 4]| -> bool {
            match (self.tables.get(hea), self.tables.get(mtx)) {
                (None, None) => true,
                (Some(h), Some(m)) => {
                    let Some(n) = u16_at(h, 34).map(usize::from) else {
                        return false;
                    };
                    h.len() >= 36
                        && n >= 1
                        && n <= ng
                        && m.len()
                            >= n.saturating_mul(4)
                                .saturating_add(ng.saturating_sub(n).saturating_mul(2))
                }
                _ => false,
            }
        };
        if !metrics(b"hhea", b"hmtx") || !metrics(b"vhea", b"vmtx") {
            return false;
        }
        if self.tables.get(b"maxp").is_none_or(|m| m.len() < 6) {
            return false;
        }
        let Some(cmap) = self.tables.get(b"cmap") else {
            return true;
        };
        let Some(n) = u16_at(cmap, 2) else {
            return false;
        };
        for i in 0..usize::from(n) {
            let rec = i.saturating_mul(8).saturating_add(4);
            let Some(off) =
                u32_at(cmap, rec.saturating_add(4)).and_then(|o| usize::try_from(o).ok())
            else {
                return false;
            };
            let Some(sub) = cmap.get(off..) else {
                return false;
            };
            let len = match u16_at(sub, 0) {
                Some(0 | 2 | 4 | 6) => u16_at(sub, 2).map(usize::from),
                Some(8 | 10 | 12 | 13) => u32_at(sub, 4).and_then(|l| usize::try_from(l).ok()),
                Some(14) => u32_at(sub, 2).and_then(|l| usize::try_from(l).ok()),
                _ => None,
            };
            if len.is_none_or(|l| l > sub.len()) {
                return false;
            }
        }
        true
    }

    /// A table's bytes.
    pub(crate) fn table(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        self.tables.get(tag).copied()
    }

    /// The CFF program, in a font with CFF outlines.
    pub(crate) fn cff(&self) -> Option<&'a [u8]> {
        self.loca.is_empty().then(|| self.table(b"CFF ")).flatten()
    }

    /// Glyph offsets into `glyf` (`num_glyphs + 1` entries).
    pub(crate) fn loca(&self) -> &[u32] {
        &self.loca
    }

    /// Font units per em (`head`), 1000 when unreadable or out of range.
    pub(crate) fn units_per_em(&self) -> f64 {
        match self.table(b"head").and_then(|h| u16_at(h, 18)) {
            Some(u) if (16..=16384).contains(&u) => f64::from(u),
            _ => 1000.0,
        }
    }

    /// The `glyf` data of glyph `gid` (empty for an empty glyph).
    pub(crate) fn glyph(&self, gid: u16) -> &'a [u8] {
        let g = usize::from(gid);
        let (Some(&a), Some(&b)) = (self.loca.get(g), self.loca.get(g.saturating_add(1))) else {
            return &[];
        };
        self.tables
            .get(b"glyf")
            .and_then(|glyf| glyf.get(a as usize..b as usize))
            .unwrap_or(&[])
    }

    #[cfg(test)]
    pub(crate) fn glyph_bytes(&self, gid: u16) -> &'a [u8] {
        self.glyph(gid)
    }

    /// Glyphs a composite glyph is built from.
    fn components(&self, gid: u16) -> Vec<u16> {
        component_refs(self.glyph(gid))
            .into_iter()
            .map(|(_, g)| g)
            .collect()
    }

    /// `keep` plus glyph 0 and every component they use.
    pub(crate) fn closure(&self, keep: &BTreeSet<u16>) -> BTreeSet<u16> {
        let mut all: BTreeSet<u16> = BTreeSet::new();
        all.extend(keep.iter().copied().filter(|g| *g < self.num_glyphs));
        all.insert(0);
        let mut frontier: Vec<(u16, usize)> = all.iter().map(|g| (*g, 0)).collect();
        while let Some((g, depth)) = frontier.pop() {
            if depth >= MAX_COMPOSITE_DEPTH {
                continue;
            }
            for c in self.components(g) {
                if c < self.num_glyphs && all.insert(c) {
                    frontier.push((c, depth.saturating_add(1)));
                }
            }
        }
        all
    }

    /// Character code (or code point) → glyph for one `cmap` subtable,
    /// `(platform, encoding)`. Formats 0, 4, 6 and 12.
    pub(crate) fn cmap_lookup(&self, platform: u16, encoding: u16, code: u32) -> Option<u16> {
        cmap_lookup_in(self.tables.get(b"cmap")?, platform, encoding, code)
    }

    /// Glyph for a `post` (format 2) glyph name.
    pub(crate) fn post_glyph(&self, name: &[u8]) -> Option<u16> {
        let post = *self.tables.get(b"post")?;
        if u32_at(post, 0)? != 0x0002_0000 {
            return None;
        }
        let n = u16_at(post, 32)?;
        let names_at = 34usize.checked_add(usize::from(n).checked_mul(2)?)?;
        // Custom names, in order, after the index array.
        let mut custom: Vec<&[u8]> = Vec::new();
        let mut at = names_at;
        while let Some(&len) = post.get(at) {
            let s =
                post.get(at.checked_add(1)?..at.checked_add(1)?.checked_add(usize::from(len))?)?;
            custom.push(s);
            at = at.checked_add(1)?.checked_add(usize::from(len))?;
        }
        for g in 0..n {
            let idx = u16_at(post, 34usize.checked_add(usize::from(g).checked_mul(2)?)?)?;
            let gname = if idx < 258 {
                crate::glyphnames::MAC_GLYPHS
                    .get(usize::from(idx))
                    .map(|s| s.as_bytes())
            } else {
                custom.get(usize::from(idx).checked_sub(258)?).copied()
            };
            if gname == Some(name) {
                return Some(g);
            }
        }
        None
    }

    /// Glyph → `post` (format 2) glyph name, for every glyph that has one
    /// (#125: text for symbolic fonts without a Unicode `cmap`).
    pub(crate) fn post_names(&self) -> BTreeMap<u16, String> {
        let mut out = BTreeMap::new();
        let Some(post) = self.tables.get(b"post").copied() else {
            return out;
        };
        if u32_at(post, 0) != Some(0x0002_0000) {
            return out;
        }
        let Some(n) = u16_at(post, 32) else {
            return out;
        };
        let names_at = 34usize.saturating_add(usize::from(n).saturating_mul(2));
        let mut custom: Vec<&[u8]> = Vec::new();
        let mut at = names_at;
        while let Some(&len) = post.get(at) {
            let start = at.saturating_add(1);
            let Some(s) = post.get(start..start.saturating_add(usize::from(len))) else {
                break;
            };
            custom.push(s);
            at = start.saturating_add(usize::from(len));
        }
        for g in 0..n {
            let Some(idx) = u16_at(
                post,
                34usize.saturating_add(usize::from(g).saturating_mul(2)),
            ) else {
                break;
            };
            let name = if idx < 258 {
                crate::glyphnames::MAC_GLYPHS
                    .get(usize::from(idx))
                    .map(|s| s.as_bytes())
            } else {
                usize::from(idx)
                    .checked_sub(258)
                    .and_then(|i| custom.get(i).copied())
            };
            if let Some(name) = name.and_then(|n| std::str::from_utf8(n).ok()) {
                out.insert(g, name.to_owned());
            }
        }
        out
    }

    /// Glyph → code point from the font's Unicode `cmap` subtable ((3,10),
    /// (3,1) or (0,*); formats 4 and 12), the inverse of the cmap (#125).
    /// A glyph reached by several code points keeps the lowest one outside
    /// the Private Use Area.
    pub(crate) fn unicode_by_glyph(&self) -> BTreeMap<u16, u32> {
        let mut out: BTreeMap<u16, u32> = BTreeMap::new();
        let Some(cmap) = self.tables.get(b"cmap").copied() else {
            return out;
        };
        let n = usize::from(u16_at(cmap, 2).unwrap_or(0));
        let mut best: Option<(u8, usize)> = None;
        for i in 0..n {
            let rec = 4usize.saturating_add(i.saturating_mul(8));
            let (Some(pl), Some(enc), Some(off)) = (
                u16_at(cmap, rec),
                u16_at(cmap, rec.saturating_add(2)),
                u32_at(cmap, rec.saturating_add(4)),
            ) else {
                continue;
            };
            let rank = match (pl, enc) {
                (3, 10) => 0,
                (0, _) => 1,
                (3, 1) => 2,
                _ => continue,
            };
            if best.is_none_or(|(r, _)| rank < r) {
                best = Some((rank, usize::try_from(off).unwrap_or(usize::MAX)));
            }
        }
        let Some(sub) = best.and_then(|(_, off)| cmap.get(off..)) else {
            return out;
        };
        let mut add = |code: u32, gid: u16| {
            if gid == 0 {
                return;
            }
            let pua = |c: u32| (0xE000..=0xF8FF).contains(&c);
            match out.get(&gid) {
                Some(&old) if !(pua(old) && !pua(code)) => {}
                _ => {
                    out.insert(gid, code);
                }
            }
        };
        // At most this many mappings are read, whatever the table claims.
        let mut budget: u32 = 0x2_0000;
        match u16_at(sub, 0) {
            Some(4) => {
                let segs = usize::from(u16_at(sub, 6).unwrap_or(0) / 2);
                for s in 0..segs {
                    let end_at = 14usize.saturating_add(s.saturating_mul(2));
                    let start_at = end_at
                        .saturating_add(segs.saturating_mul(2))
                        .saturating_add(2);
                    let (Some(end), Some(start)) = (u16_at(sub, end_at), u16_at(sub, start_at))
                    else {
                        break;
                    };
                    if start > end {
                        continue;
                    }
                    for code in start..=end {
                        if budget == 0 {
                            return out;
                        }
                        budget = budget.saturating_sub(1);
                        if let Some(g) = format4(sub, u32::from(code)) {
                            add(u32::from(code), g);
                        }
                        if code == u16::MAX {
                            break;
                        }
                    }
                }
            }
            Some(12) => {
                let groups = usize::try_from(u32_at(sub, 12).unwrap_or(0)).unwrap_or(0);
                for g in 0..groups {
                    let at = 16usize.saturating_add(g.saturating_mul(12));
                    let (Some(start), Some(end), Some(gid)) = (
                        u32_at(sub, at),
                        u32_at(sub, at.saturating_add(4)),
                        u32_at(sub, at.saturating_add(8)),
                    ) else {
                        break;
                    };
                    for code in start..=end.min(0x10_FFFF) {
                        if budget == 0 {
                            return out;
                        }
                        budget = budget.saturating_sub(1);
                        if let Ok(g) = u16::try_from(gid.saturating_add(code.saturating_sub(start)))
                        {
                            add(code, g);
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// Glyph and table bytes subsetting to `keep` would remove, without
    /// building the font: the part of the saving that survives compression.
    pub(crate) fn removable(&self, keep: &BTreeSet<u16>) -> usize {
        let keep = self.closure(keep);
        let glyphs: usize = (0..self.num_glyphs)
            .filter(|g| !keep.contains(g))
            .map(|g| self.glyph(g).len())
            .sum();
        let dropped: usize = self
            .tables
            .iter()
            .filter(|(t, _)| DROP.contains(t))
            .map(|(_, b)| b.len())
            .sum();
        glyphs.saturating_add(dropped)
    }

    /// The font with only `keep` (closed over composites) kept, glyph IDs
    /// unchanged, and unused tables dropped. `None` when that would not be
    /// smaller.
    pub(crate) fn subset(&self, keep: &BTreeSet<u16>) -> Option<Vec<u8>> {
        let keep = self.closure(keep);
        let mut glyf = Vec::new();
        let mut loca: Vec<u32> = Vec::with_capacity(usize::from(self.num_glyphs).saturating_add(1));
        for g in 0..self.num_glyphs {
            loca.push(u32::try_from(glyf.len()).ok()?);
            if keep.contains(&g) {
                glyf.extend_from_slice(self.glyph(g));
                // 4-byte glyph alignment (also keeps short offsets even).
                while glyf.len() % 4 != 0 {
                    glyf.push(0);
                }
            }
        }
        loca.push(u32::try_from(glyf.len()).ok()?);
        let long = glyf.len() > 0x1_FFFE;
        let mut loca_bytes =
            Vec::with_capacity(loca.len().saturating_mul(if long { 4 } else { 2 }));
        for v in &loca {
            if long {
                loca_bytes.extend_from_slice(&v.to_be_bytes());
            } else {
                loca_bytes.extend_from_slice(&u16::try_from(v / 2).ok()?.to_be_bytes());
            }
        }
        let mut head = self.tables.get(b"head")?.to_vec();
        head.get_mut(50..52)?
            .copy_from_slice(&u16::from(long).to_be_bytes());
        // checkSumAdjustment is recomputed over the whole file below.
        head.get_mut(8..12)?.copy_from_slice(&[0; 4]);

        let mut out_tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(self.tables.len());
        for (tag, body) in &self.tables {
            if DROP.contains(&tag) {
                continue;
            }
            let body = match tag {
                b"glyf" => std::mem::take(&mut glyf),
                b"loca" => std::mem::take(&mut loca_bytes),
                b"head" => std::mem::take(&mut head),
                _ => body.to_vec(),
            };
            out_tables.push((*tag, body));
        }
        let out = write_sfnt(u32_at(self.data, self.header)?, out_tables)?;
        (out.len() < self.data.len()).then_some(out)
    }

    /// A new font whose glyphs are `order` (glyph `i` is old glyph
    /// `order[i]`), then the components those use, with composite glyphs
    /// pointed at the new numbers. For fonts Quire embeds itself (#138),
    /// where it writes every reference to a glyph: `cmap`, `post` names
    /// and vertical metrics are not carried over, and only the tables a
    /// PDF renderer reads are kept.
    pub(crate) fn subset_renumbered(&self, order: &[u16]) -> Option<Vec<u8>> {
        // Old glyph → new glyph.
        let mut new: Vec<Option<u16>> = vec![None; usize::from(self.num_glyphs)];
        let mut list: Vec<u16> = Vec::new();
        let push = |g: u16, new: &mut [Option<u16>], list: &mut Vec<u16>| -> Option<()> {
            if let Some(slot @ None) = new.get_mut(usize::from(g)) {
                *slot = Some(u16::try_from(list.len()).ok()?);
                list.push(g);
            }
            Some(())
        };
        // Every entry of `order` gets its slot, so glyph `i` is always
        // `order[i]`: one past the font's glyphs (a damaged `cmap`) becomes
        // an empty glyph, and a repeat a copy.
        for &g in order {
            let at = u16::try_from(list.len()).ok()?;
            if let Some(slot @ None) = new.get_mut(usize::from(g)) {
                *slot = Some(at);
            }
            list.push(g);
        }
        let mut i = 0usize;
        let mut depth_end = list.len();
        let mut depth = 0usize;
        while let Some(&g) = list.get(i) {
            if i == depth_end {
                depth = depth.saturating_add(1);
                depth_end = list.len();
            }
            if depth < MAX_COMPOSITE_DEPTH {
                for c in self.components(g) {
                    push(c, &mut new, &mut list)?;
                }
            }
            i = i.saturating_add(1);
        }

        let (hhea, hmtx) = (self.tables.get(b"hhea")?, self.tables.get(b"hmtx")?);
        let nh = usize::from(u16_at(hhea, 34)?.max(1));
        let metric = |g: u16| -> (u16, u16) {
            let g = usize::from(g);
            let adv = u16_at(hmtx, g.min(nh.saturating_sub(1)).saturating_mul(4)).unwrap_or(0);
            let lsb = if g < nh {
                u16_at(hmtx, g.saturating_mul(4).saturating_add(2))
            } else {
                u16_at(
                    hmtx,
                    nh.saturating_mul(4)
                        .saturating_add(g.saturating_sub(nh).saturating_mul(2)),
                )
            };
            (adv, lsb.unwrap_or(0))
        };

        let mut glyf = Vec::new();
        let mut loca: Vec<u32> = Vec::with_capacity(list.len().saturating_add(1));
        let mut mtx = Vec::with_capacity(list.len().saturating_mul(4));
        for &g in &list {
            loca.push(u32::try_from(glyf.len()).ok()?);
            let start = glyf.len();
            let data = self.glyph(g);
            glyf.extend_from_slice(data);
            for (at, old) in component_refs(data) {
                let to = new.get(usize::from(old)).copied().flatten().unwrap_or(0);
                glyf.get_mut(start.checked_add(at)?..start.checked_add(at)?.checked_add(2)?)?
                    .copy_from_slice(&to.to_be_bytes());
            }
            while glyf.len() % 4 != 0 {
                glyf.push(0);
            }
            let (adv, lsb) = metric(g);
            mtx.extend_from_slice(&adv.to_be_bytes());
            mtx.extend_from_slice(&lsb.to_be_bytes());
        }
        loca.push(u32::try_from(glyf.len()).ok()?);
        let long = glyf.len() > 0x1_FFFE;
        let mut loca_bytes = Vec::new();
        for v in &loca {
            if long {
                loca_bytes.extend_from_slice(&v.to_be_bytes());
            } else {
                loca_bytes.extend_from_slice(&u16::try_from(v / 2).ok()?.to_be_bytes());
            }
        }
        let count = u16::try_from(list.len()).ok()?;
        let mut head = self.tables.get(b"head")?.to_vec();
        head.get_mut(50..52)?
            .copy_from_slice(&u16::from(long).to_be_bytes());
        head.get_mut(8..12)?.copy_from_slice(&[0; 4]);
        let mut hhea = hhea.to_vec();
        hhea.get_mut(34..36)?.copy_from_slice(&count.to_be_bytes());
        let mut maxp = self.tables.get(b"maxp")?.to_vec();
        maxp.get_mut(4..6)?.copy_from_slice(&count.to_be_bytes());
        // post format 3: the header only, no glyph names.
        let mut post = self
            .tables
            .get(b"post")
            .and_then(|p| p.get(..32))
            .map_or_else(|| vec![0; 32], <[u8]>::to_vec);
        post.get_mut(..4)?
            .copy_from_slice(&0x0003_0000u32.to_be_bytes());
        // An empty (3,1) format 4 cmap: the PDF maps codes to glyphs.
        let cmap: Vec<u8> = [
            0u16, 1, 3, 1, 0, 12, // header and one record (offset 12)
            4, 24, 0, 2, 2, 0, 0, // format 4, length, language, segments
            0xFFFF, 0, 0xFFFF, 1, 0, // end, pad, start, delta, range offset
        ]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect();

        let mut out: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"glyf", glyf),
            (*b"loca", loca_bytes),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", mtx),
            (*b"maxp", maxp),
            (*b"post", post),
            (*b"cmap", cmap),
        ];
        for tag in [b"name", b"OS/2", b"cvt ", b"fpgm", b"prep", b"gasp"] {
            if let Some(t) = self.tables.get(tag) {
                out.push((*tag, t.to_vec()));
            }
        }
        write_sfnt(0x0001_0000, out)
    }
}

/// A composite glyph's components: (offset of the glyph index in `g`,
/// glyph index). Empty for a simple glyph.
fn component_refs(g: &[u8]) -> Vec<(usize, u16)> {
    let mut out = Vec::new();
    if !matches!(u16_at(g, 0), Some(n) if (n as i16) < 0) {
        return out;
    }
    let mut at = 10usize;
    loop {
        let (Some(flags), Some(index)) = (u16_at(g, at), u16_at(g, at.saturating_add(2))) else {
            return out;
        };
        out.push((at.saturating_add(2), index));
        at = at.saturating_add(4);
        at = at.saturating_add(if flags & 0x0001 != 0 { 4 } else { 2 });
        at = at.saturating_add(if flags & 0x0008 != 0 {
            2
        } else if flags & 0x0040 != 0 {
            4
        } else if flags & 0x0080 != 0 {
            8
        } else {
            0
        });
        if flags & 0x0020 == 0 {
            return out;
        }
    }
}

/// cmap format 4 lookup (segment mapping to delta values).
fn format4(sub: &[u8], code: u32) -> Option<u16> {
    let code = u16::try_from(code).ok()?;
    let segs = usize::from(u16_at(sub, 6)? / 2);
    let ends = 14usize;
    let starts = ends.checked_add(segs.checked_mul(2)?)?.checked_add(2)?;
    let deltas = starts.checked_add(segs.checked_mul(2)?)?;
    let ranges = deltas.checked_add(segs.checked_mul(2)?)?;
    for s in 0..segs {
        let end = u16_at(sub, ends.checked_add(s.checked_mul(2)?)?)?;
        if code > end {
            continue;
        }
        let start = u16_at(sub, starts.checked_add(s.checked_mul(2)?)?)?;
        if code < start {
            return None;
        }
        let delta = u16_at(sub, deltas.checked_add(s.checked_mul(2)?)?)?;
        let range_at = ranges.checked_add(s.checked_mul(2)?)?;
        let range = u16_at(sub, range_at)?;
        if range == 0 {
            return Some(code.wrapping_add(delta));
        }
        let at = range_at
            .checked_add(usize::from(range))?
            .checked_add(usize::from(code.checked_sub(start)?).checked_mul(2)?)?;
        let g = u16_at(sub, at)?;
        return (g != 0).then(|| g.wrapping_add(delta));
    }
    None
}

fn checksum(b: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in b.chunks(4) {
        let mut w = [0u8; 4];
        for (d, s) in w.iter_mut().zip(chunk) {
            *d = *s;
        }
        sum = sum.wrapping_add(u32::from_be_bytes(w));
    }
    sum
}

/// A complete sfnt from its tables (written sorted by tag, 4-byte
/// aligned), with table checksums and `head.checkSumAdjustment` set. Tags
/// are unique.
fn write_sfnt(version: u32, mut tables: Vec<([u8; 4], Vec<u8>)>) -> Option<Vec<u8>> {
    // Insertion sort: a dozen tables, and no sort code for this type.
    for i in 1..tables.len() {
        let mut j = i;
        while let Some(k) = j.checked_sub(1)
            && tables.get(k).map(|t| t.0) > tables.get(j).map(|t| t.0)
        {
            tables.swap(k, j);
            j = k;
        }
    }
    let n = u16::try_from(tables.len()).ok()?;
    let mut pow = 1u16;
    let mut log = 0u16;
    while pow.checked_mul(2)? <= n {
        pow = pow.checked_mul(2)?;
        log = log.checked_add(1)?;
    }
    let search = pow.checked_mul(16)?;
    let mut out = Vec::new();
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search.to_be_bytes());
    out.extend_from_slice(&log.to_be_bytes());
    out.extend_from_slice(&n.checked_mul(16)?.checked_sub(search)?.to_be_bytes());
    let dir = out.len();
    out.resize(dir.checked_add(usize::from(n).checked_mul(16)?)?, 0);
    let mut head_at = None;
    for (i, (tag, body)) in tables.iter().enumerate() {
        let off = out.len();
        if tag == b"head" {
            head_at = Some(off);
        }
        out.extend_from_slice(body);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        let rec = dir.checked_add(i.checked_mul(16)?)?;
        let r = out.get_mut(rec..rec.checked_add(16)?)?;
        r.get_mut(0..4)?.copy_from_slice(tag);
        r.get_mut(4..8)?
            .copy_from_slice(&checksum(body).to_be_bytes());
        r.get_mut(8..12)?
            .copy_from_slice(&u32::try_from(off).ok()?.to_be_bytes());
        r.get_mut(12..16)?
            .copy_from_slice(&u32::try_from(body.len()).ok()?.to_be_bytes());
    }
    if let Some(h) = head_at {
        let adj = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
        out.get_mut(h.checked_add(8)?..h.checked_add(12)?)?
            .copy_from_slice(&adj.to_be_bytes());
    }
    Some(out)
}

/// Character code (or code point) → glyph in a `cmap` table, for one
/// `(platform, encoding)` subtable. Formats 0, 4, 6 and 12.
pub(crate) fn cmap_lookup_in(cmap: &[u8], platform: u16, encoding: u16, code: u32) -> Option<u16> {
    let n = usize::from(u16_at(cmap, 2)?);
    for i in 0..n {
        let rec = 4usize.checked_add(i.checked_mul(8)?)?;
        if u16_at(cmap, rec)? != platform || u16_at(cmap, rec.checked_add(2)?)? != encoding {
            continue;
        }
        let off = usize::try_from(u32_at(cmap, rec.checked_add(4)?)?).ok()?;
        let sub = cmap.get(off..)?;
        return match u16_at(sub, 0)? {
            0 => {
                let c = usize::try_from(code).ok()?;
                if c > 255 {
                    return None;
                }
                sub.get(6usize.checked_add(c)?).map(|g| u16::from(*g))
            }
            4 => format4(sub, code),
            6 => {
                let first = u32::from(u16_at(sub, 6)?);
                let count = u32::from(u16_at(sub, 8)?);
                let i = code.checked_sub(first)?;
                if i >= count {
                    return None;
                }
                u16_at(
                    sub,
                    10usize.checked_add(usize::try_from(i).ok()?.checked_mul(2)?)?,
                )
            }
            12 => {
                let groups = usize::try_from(u32_at(sub, 12)?).ok()?;
                for g in 0..groups {
                    let at = 16usize.checked_add(g.checked_mul(12)?)?;
                    let (start, end, gid) = (
                        u32_at(sub, at)?,
                        u32_at(sub, at.checked_add(4)?)?,
                        u32_at(sub, at.checked_add(8)?)?,
                    );
                    if (start..=end).contains(&code) {
                        return u16::try_from(gid.checked_add(code.checked_sub(start)?)?).ok();
                    }
                }
                None
            }
            _ => None,
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_truetype() {
        assert!(Font::parse(b"OTTO\0\0\0\0").is_none());
        assert!(Font::parse(b"").is_none());
        assert!(Font::parse(&[0, 1, 0, 0, 0, 1]).is_none());
    }

    #[test]
    fn renumbered_subset_keeps_every_slot() {
        let data = include_bytes!("../tests/data/text-cjk.ttf");
        let font = Font::parse(data).unwrap();
        // 999 is past the font's glyphs: an empty slot, not a shift.
        let out = font.subset_renumbered(&[0, 5, 999, 3]).unwrap();
        let sub = Font::parse(&out).unwrap();
        assert_eq!(sub.num_glyphs, 4);
        // Glyph data is padded to 4 bytes.
        let same = |a: &[u8], b: &[u8]| a.starts_with(b) && a.len() - b.len() < 4;
        assert!(same(sub.glyph(1), font.glyph(5)));
        assert!(sub.glyph(2).is_empty());
        assert!(same(sub.glyph(3), font.glyph(3)));
        assert!(sub.table(b"GSUB").is_none() && sub.table(b"vmtx").is_none());
    }

    #[test]
    fn checksums_pad() {
        assert_eq!(checksum(&[0, 0, 0, 1, 2]), 1 + 0x0200_0000);
    }
}
