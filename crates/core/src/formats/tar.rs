//! A TAR reader for CBT archives (#143, D145): ustar and old-style headers,
//! GNU long names and pax `path` records. Only regular files are listed.

pub(crate) struct Entry<'a> {
    pub(crate) name: Vec<u8>,
    pub(crate) data: &'a [u8],
}

fn octal(f: &[u8]) -> Option<u64> {
    let s = f
        .iter()
        .skip_while(|b| **b == b' ')
        .take_while(|b| (b'0'..=b'7').contains(b));
    let mut v = 0u64;
    let mut any = false;
    for b in s {
        v = v
            .checked_mul(8)?
            .checked_add(u64::from(b.saturating_sub(b'0')))?;
        any = true;
    }
    any.then_some(v)
}

fn cstr(f: &[u8]) -> &[u8] {
    f.split(|b| *b == 0).next().unwrap_or(&[])
}

/// Whether a 512-byte header's checksum matches.
fn checksum_ok(h: &[u8]) -> bool {
    let Some(want) = h.get(148..156).and_then(octal) else {
        return false;
    };
    let sum: u64 = h
        .iter()
        .enumerate()
        .map(|(i, b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u64::from(*b)
            }
        })
        .sum();
    sum == want
}

/// Whether `d` starts with a TAR header.
pub(crate) fn is_tar(d: &[u8]) -> bool {
    d.get(..512).is_some_and(checksum_ok) && d.first().is_some_and(|b| *b != 0)
}

pub(crate) fn entries(d: &[u8]) -> Vec<Entry<'_>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut long: Option<Vec<u8>> = None;
    while let Some(h) = d.get(at..at.saturating_add(512)) {
        if h.iter().all(|b| *b == 0) || !checksum_ok(h) {
            break;
        }
        let size = h.get(124..136).and_then(octal).unwrap_or(0);
        let Ok(size) = usize::try_from(size) else {
            break;
        };
        let start = at.saturating_add(512);
        let data = d
            .get(start..start.saturating_add(size).min(d.len()))
            .unwrap_or(&[]);
        let kind = h.get(156).copied().unwrap_or(0);
        match kind {
            b'L' => long = Some(cstr(data).to_vec()),
            b'x' => {
                // pax records: "<len> key=value\n".
                for rec in data.split(|b| *b == b'\n') {
                    if let Some(p) = rec.windows(5).position(|w| w == b"path=") {
                        long = rec.get(p.saturating_add(5)..).map(<[u8]>::to_vec);
                    }
                }
            }
            b'0' | 0 | b'7' => {
                let name = long.take().unwrap_or_else(|| {
                    let mut n = Vec::new();
                    let prefix = cstr(h.get(345..500).unwrap_or(&[]));
                    if h.get(257..262) == Some(b"ustar") && !prefix.is_empty() {
                        n.extend_from_slice(prefix);
                        n.push(b'/');
                    }
                    n.extend_from_slice(cstr(h.get(..100).unwrap_or(&[])));
                    n
                });
                out.push(Entry { name, data });
            }
            _ => long = None,
        }
        at = start.saturating_add(size.div_ceil(512).saturating_mul(512));
    }
    out
}
