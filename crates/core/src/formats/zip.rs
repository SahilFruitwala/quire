//! A ZIP reader for comic book archives (#143, D145): the central
//! directory, stored and deflated entries, and ZIP64 sizes and offsets.
//! Encrypted entries and other methods are listed with no data.

use crate::error::Result;
use crate::flate::inflate_raw_capped;

pub(crate) struct Entry<'a> {
    pub(crate) name: Vec<u8>,
    method: u16,
    encrypted: bool,
    size: u64,
    raw: &'a [u8],
}

fn le16(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        d.get(i..i.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn le32(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        d.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn le64(d: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        d.get(i..i.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// The entries of the archive, in directory order; `None` if no central
/// directory is found.
pub(crate) fn entries(d: &[u8]) -> Option<Vec<Entry<'_>>> {
    // The end record is in the last 64 KiB + 22 bytes (its comment).
    let lo = d.len().saturating_sub(65_557);
    let eocd = (lo..d.len().saturating_sub(21))
        .rev()
        .find(|&i| d.get(i..i.saturating_add(4)) == Some(b"PK\x05\x06"))?;
    let mut count = u64::from(le16(d, eocd.checked_add(10)?)?);
    let mut cd = u64::from(le32(d, eocd.checked_add(16)?)?);
    if count == 0xFFFF || cd == 0xFFFF_FFFF {
        let loc = eocd.checked_sub(20)?;
        if d.get(loc..loc.checked_add(4)?) == Some(b"PK\x06\x07") {
            let z = usize::try_from(le64(d, loc.checked_add(8)?)?).ok()?;
            if d.get(z..z.checked_add(4)?) == Some(b"PK\x06\x06") {
                count = le64(d, z.checked_add(32)?)?;
                cd = le64(d, z.checked_add(48)?)?;
            }
        }
    }
    let mut at = usize::try_from(cd).ok()?;
    let mut out = Vec::new();
    for _ in 0..count.min(1 << 20) {
        if d.get(at..at.checked_add(4)?) != Some(b"PK\x01\x02") {
            break;
        }
        let flags = le16(d, at.checked_add(8)?)?;
        let method = le16(d, at.checked_add(10)?)?;
        let mut csize = u64::from(le32(d, at.checked_add(20)?)?);
        let mut size = u64::from(le32(d, at.checked_add(24)?)?);
        let nlen = usize::from(le16(d, at.checked_add(28)?)?);
        let elen = usize::from(le16(d, at.checked_add(30)?)?);
        let clen = usize::from(le16(d, at.checked_add(32)?)?);
        let mut local = u64::from(le32(d, at.checked_add(42)?)?);
        let name_at = at.checked_add(46)?;
        let name = d.get(name_at..name_at.checked_add(nlen)?)?.to_vec();
        // ZIP64 extra field: the values that overflowed, in order.
        let extra =
            d.get(name_at.checked_add(nlen)?..name_at.checked_add(nlen)?.checked_add(elen)?)?;
        let mut e = 0usize;
        while let (Some(id), Some(len)) = (le16(extra, e), le16(extra, e.saturating_add(2))) {
            let body = extra
                .get(e.saturating_add(4)..e.saturating_add(4).saturating_add(usize::from(len)));
            if id == 1
                && let Some(b) = body
            {
                let mut k = 0usize;
                for v in [&mut size, &mut csize, &mut local] {
                    if *v == 0xFFFF_FFFF {
                        if let Some(x) = le64(b, k) {
                            *v = x;
                        }
                        k = k.saturating_add(8);
                    }
                }
            }
            e = e.saturating_add(4).saturating_add(usize::from(len));
        }
        at = name_at
            .checked_add(nlen)?
            .checked_add(elen)?
            .checked_add(clen)?;
        // The local header's own name and extra lengths place the data.
        let raw = (|| {
            let l = usize::try_from(local).ok()?;
            if d.get(l..l.checked_add(4)?) != Some(b"PK\x03\x04") {
                return None;
            }
            let start = l
                .checked_add(30)?
                .checked_add(usize::from(le16(d, l.checked_add(26)?)?))?
                .checked_add(usize::from(le16(d, l.checked_add(28)?)?))?;
            let end = start.checked_add(usize::try_from(csize).ok()?)?;
            d.get(start..end.min(d.len()))
        })()
        .unwrap_or(&[]);
        out.push(Entry {
            name,
            method,
            encrypted: flags & 1 != 0,
            size,
            raw,
        });
    }
    Some(out)
}

impl Entry<'_> {
    /// The entry's data, at most `cap` bytes; an error for encrypted
    /// entries, unknown methods and data larger than `cap`.
    pub(crate) fn data(&self, cap: u64) -> Result<Vec<u8>> {
        use crate::create::{syntax, unsupported};
        use crate::error::{Error, LimitKind};
        if self.encrypted {
            return Err(unsupported("encrypted ZIP entry"));
        }
        let limit = || {
            Error::limit(
                LimitKind::StreamDecoded,
                "ZIP entry is larger than the decoded-stream limit",
            )
        };
        if self.size > cap {
            return Err(limit());
        }
        let capz = usize::try_from(cap).unwrap_or(usize::MAX);
        match self.method {
            0 => Ok(self.raw.to_vec()),
            8 => {
                let want = usize::try_from(self.size).unwrap_or(capz);
                let (out, _) = inflate_raw_capped(
                    self.raw,
                    want.saturating_add(1).min(capz.saturating_add(1)),
                );
                if out.len() > capz {
                    return Err(limit());
                }
                if out.is_empty() && self.size > 0 {
                    return Err(syntax("ZIP entry data is corrupt"));
                }
                Ok(out)
            }
            _ => Err(unsupported("ZIP compression method")),
        }
    }
}
