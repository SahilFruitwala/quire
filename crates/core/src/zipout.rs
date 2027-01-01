//! A ZIP archive as written (PKWARE APPNOTE 4.3), for comic book archives
//! (D294) and Word files (D315). Members carry fixed dates, so the same
//! input gives the same file. There is no ZIP64 (4.4): an archive holds at
//! most 65,535 members and stays under 4 GiB.

use crate::error::{Error, ErrorKind, Result};
use crate::render::encode::crc32;

/// Version 1.0 extracts stored files, 2.0 deflated ones.
const STORED: (u16, u16) = (10, 0);
#[cfg(feature = "docx")]
const DEFLATED: (u16, u16) = (20, 8);
/// 1980-01-01, the first MS-DOS date; the time is 0.
const DOS_DATE: u16 = 0x0021;
/// Bytes of a local header, a central directory header and the end record,
/// without names.
const LOCAL: usize = 30;
const CENTRAL: usize = 46;
const END: usize = 22;

/// Whether an archive of `written` bytes of members and `central` bytes of
/// directory can take `data` more under a name of `name` bytes and still
/// give every size and offset in 32 bits (`0xFFFF_FFFF` means ZIP64).
fn fits(written: usize, central: usize, name: usize, data: usize) -> bool {
    let total = [written, central, name, name, data, LOCAL, CENTRAL, END]
        .iter()
        .fold(0u64, |n, &v| n.saturating_add(v as u64));
    total < u64::from(u32::MAX)
}

#[derive(Default)]
pub(crate) struct Zip {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

impl Zip {
    /// Append `data` as the stored file `name`.
    pub fn add(&mut self, name: &str, data: &[u8]) -> Result<()> {
        self.member(name, STORED, data, data)
    }

    /// Append `data` as the deflated file `name`.
    #[cfg(feature = "docx")]
    pub fn add_deflated(&mut self, name: &str, data: &[u8]) -> Result<()> {
        // ZIP holds the deflate stream without zlib's 2-byte header and
        // 4-byte Adler-32.
        let zlib = crate::flate::deflate_zlib(data);
        let raw = zlib
            .get(2..zlib.len().saturating_sub(4))
            .unwrap_or_default();
        self.member(name, DEFLATED, data, raw)
    }

    fn member(
        &mut self,
        name: &str,
        (version, method): (u16, u16),
        data: &[u8],
        packed: &[u8],
    ) -> Result<()> {
        let refused = |m: &str| Err(Error::new(ErrorKind::InvalidArgument, m.to_owned()));
        if self.count == u16::MAX {
            return refused("the archive would pass 65535 members");
        }
        if !fits(self.out.len(), self.central.len(), name.len(), packed.len())
            || u32::try_from(data.len()).is_err()
        {
            return refused("the archive would pass 4 GiB");
        }
        // `fits` bounds the sizes and the offset.
        let short = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let offset = short(self.out.len());
        let name_len = u16::try_from(name.len()).unwrap_or(u16::MAX);
        // What the two headers share: version needed, flags, method, time,
        // date, CRC-32, both sizes, the name's length and no extra field.
        let mut common = Vec::with_capacity(26);
        for v in [version, 0, method, 0, DOS_DATE] {
            common.extend_from_slice(&v.to_le_bytes());
        }
        for v in [crc32(&[data]), short(packed.len()), short(data.len())] {
            common.extend_from_slice(&v.to_le_bytes());
        }
        common.extend_from_slice(&name_len.to_le_bytes());
        common.extend_from_slice(&[0, 0]);

        self.out.extend_from_slice(b"PK\x03\x04");
        self.out.extend_from_slice(&common);
        self.out.extend_from_slice(name.as_bytes());
        self.out.extend_from_slice(packed);

        // Made by version 0 of MS-DOS; no comment, disk 0, no attributes.
        self.central.extend_from_slice(b"PK\x01\x02\0\0");
        self.central.extend_from_slice(&common);
        self.central.extend_from_slice(&[0; 10]);
        self.central.extend_from_slice(&offset.to_le_bytes());
        self.central.extend_from_slice(name.as_bytes());
        self.count = self.count.saturating_add(1);
        Ok(())
    }

    /// The archive: the members, the central directory and the end record.
    pub fn finish(mut self) -> Vec<u8> {
        let at = u32::try_from(self.out.len()).unwrap_or(u32::MAX);
        let len = u32::try_from(self.central.len()).unwrap_or(u32::MAX);
        self.out.append(&mut self.central);
        self.out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        for v in [self.count, self.count] {
            self.out.extend_from_slice(&v.to_le_bytes());
        }
        for v in [len, at] {
            self.out.extend_from_slice(&v.to_le_bytes());
        }
        self.out.extend_from_slice(&[0, 0]); // no comment
        self.out
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn four_gib_is_refused_before_it_is_written() {
        let max = u32::MAX as usize;
        // One member of 8 name bytes: 30 + 46 + 22 + 16 bytes around it.
        assert!(fits(0, 0, 8, max - 115));
        assert!(!fits(0, 0, 8, max - 114));
        assert!(!fits(max - 1000, 900, 8, 100));
        assert!(!fits(usize::MAX, usize::MAX, 8, usize::MAX));
    }
}
