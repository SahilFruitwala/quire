//! Saving to fit a target size (#109, D141).
//!
//! [`Document::save_to_target`] tries a ladder of compress settings, from
//! lossless to the strongest lossy one, on the open document, and keeps the
//! gentlest that fits. The input is parsed once; each try is a save.

use crate::error::{Error, ErrorKind};
use crate::{Document, ImageOptions, Result, SaveOptions, SaveReport};

/// One lossy step of [`TARGET_LADDER`]: the image settings, and whether
/// vector precision is trimmed (D133).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetStep {
    pub images: ImageOptions,
    pub trim_vectors: bool,
}

const fn step(
    max_dpi: u32,
    min_ssim: u16,
    min_quality: u8,
    quality: u8,
    min_palette_psnr: u16,
    bilevel: u32,
    trim_vectors: bool,
) -> TargetStep {
    TargetStep {
        images: ImageOptions {
            quality,
            max_dpi: Some(max_dpi),
            grayscale: false,
            bilevel: if bilevel == 0 { None } else { Some(bilevel) },
            min_ssim: Some(min_ssim),
            min_quality,
            min_palette_psnr: Some(min_palette_psnr),
        },
        trim_vectors,
    }
}

/// The lossy steps tried after lossless compress, gentlest first:
/// filemite's light, balanced and strong presets, then two beyond strong
/// for files that must get very small. Only filemite's numbers were taken
/// (D141). SSIM in thousandths, PSNR in tenths of a dB.
pub const TARGET_LADDER: [TargetStep; 5] = [
    step(200, 975, 60, 92, 450, 0, false),
    step(150, 955, 45, 85, 400, 300, true),
    step(100, 930, 35, 75, 360, 200, true),
    step(72, 910, 30, 65, 340, 200, true),
    step(50, 880, 25, 55, 320, 150, true),
];

/// Options for [`Document::save_to_target`].
#[derive(Debug, Clone, Default)]
pub struct TargetOptions {
    /// The largest output wanted, in bytes.
    pub target: u64,
    /// Convert colour images (D134) and content colours (D146) to gray in
    /// every try. Lossless compress is then skipped, as it can't convert
    /// images.
    pub grayscale: bool,
    /// Settings every try starts from: the xref form, zlib level,
    /// `recompress_flate`, font subsetting, vector trimming, clean and
    /// encryption.
    /// `compress` is always on and `images` is set by each step;
    /// `incremental` is refused.
    pub save: SaveOptions,
}

/// The result of [`Document::save_to_target`].
#[derive(Debug, Clone)]
pub struct TargetResult {
    /// The saved file: the gentlest try that fits, or the smallest try when
    /// none does.
    pub bytes: Vec<u8>,
    /// Whether `bytes` fits the target.
    pub fit: bool,
    /// The step `bytes` came from: 0 is lossless compress, `n` is
    /// `TARGET_LADDER[n - 1]`.
    pub step: usize,
    /// How many saves were made.
    pub tries: usize,
    /// What the save `bytes` came from wrote (D212), not the last try's.
    pub report: SaveReport,
}

/// The save options of `step` (0 lossless, `n` is `TARGET_LADDER[n - 1]`).
pub fn target_step_options(base: &SaveOptions, step: usize, grayscale: bool) -> SaveOptions {
    let mut o = SaveOptions {
        compress: true,
        images: None,
        ..base.clone()
    };
    o.grayscale_content |= grayscale;
    if let Some(s) = step.checked_sub(1).and_then(|i| TARGET_LADDER.get(i)) {
        o.images = Some(ImageOptions {
            grayscale,
            ..s.images.clone()
        });
        o.trim_vectors |= s.trim_vectors;
    }
    o
}

/// Find the gentlest step whose output is at most `target` bytes. Lossless
/// compress (step 0) is tried first, unless `grayscale`; then the lossy
/// steps are bisected, assuming each is no larger than the one before. At
/// most four saves.
pub(crate) fn fit(
    target: u64,
    grayscale: bool,
    mut save: impl FnMut(usize) -> Result<(Vec<u8>, SaveReport)>,
) -> Result<TargetResult> {
    let fits = |b: &[u8]| u64::try_from(b.len()).is_ok_and(|n| n <= target);
    let mut tries = 0usize;
    type Kept = (usize, Vec<u8>, SaveReport);
    let mut smallest: Option<Kept> = None;
    let keep_smallest =
        |smallest: &mut Option<Kept>, step: usize, bytes: Vec<u8>, r: SaveReport| {
            if smallest
                .as_ref()
                .is_none_or(|(_, b, _)| bytes.len() < b.len())
            {
                *smallest = Some((step, bytes, r));
            }
        };
    if !grayscale {
        let (b, report) = save(0)?;
        tries = tries.saturating_add(1);
        if fits(&b) {
            return Ok(TargetResult {
                bytes: b,
                fit: true,
                step: 0,
                tries,
                report,
            });
        }
        keep_smallest(&mut smallest, 0, b, report);
    }
    let (mut lo, mut hi) = (1usize, TARGET_LADDER.len());
    let mut best: Option<Kept> = None;
    while lo <= hi {
        let mid = lo.saturating_add(hi) / 2;
        let (b, report) = save(mid)?;
        tries = tries.saturating_add(1);
        if fits(&b) {
            best = Some((mid, b, report));
            hi = mid.saturating_sub(1);
        } else {
            keep_smallest(&mut smallest, mid, b, report);
            lo = mid.saturating_add(1);
        }
    }
    let (step, bytes, report, fit) = match (best, smallest) {
        (Some((s, b, r)), _) => (s, b, r, true),
        (None, Some((s, b, r))) => (s, b, r, false),
        (None, None) => return Err(Error::new(ErrorKind::InvalidArgument, "no step was tried")),
    };
    Ok(TargetResult {
        bytes,
        fit,
        step,
        tries,
        report,
    })
}

impl Document {
    /// Save with the gentlest compress settings whose output fits
    /// `opts.target` bytes (#109, D141): lossless compress, then the lossy
    /// steps of [`TARGET_LADDER`], bisected. The document is parsed once
    /// and each try is a save of it. When no step fits, the smallest output
    /// is returned with `fit` false.
    pub fn save_to_target(&self, opts: &TargetOptions) -> Result<TargetResult> {
        if opts.save.incremental {
            return Err(Error::new(
                ErrorKind::InvalidArgument,
                "a save to a target size cannot be incremental",
            ));
        }
        fit(opts.target, opts.grayscale, |step| {
            let bytes = self.save(&target_step_options(&opts.save, step, opts.grayscale))?;
            Ok((bytes, self.last_save_report().unwrap_or_default()))
        })
    }
}

#[cfg(test)]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    /// A save whose output for each step is `sizes[step]` bytes; records
    /// the steps tried.
    fn run(target: u64, grayscale: bool, sizes: [usize; 6]) -> (TargetResult, Vec<usize>) {
        let mut tried = Vec::new();
        let r = fit(target, grayscale, |s| {
            tried.push(s);
            Ok((vec![0u8; sizes[s]], SaveReport::default()))
        })
        .unwrap();
        (r, tried)
    }

    const SIZES: [usize; 6] = [1000, 800, 600, 400, 300, 200];

    #[test]
    fn lossless_first_then_the_gentlest_step_that_fits() {
        let (r, tried) = run(1000, false, SIZES);
        assert_eq!((r.step, r.fit, r.tries, tried), (0, true, 1, vec![0]));
        for (target, want) in [
            (800, 1),
            (700, 2),
            (600, 2),
            (450, 3),
            (300, 4),
            (250, 5),
            (200, 5),
        ] {
            let (r, tried) = run(target, false, SIZES);
            assert_eq!(
                (r.step, r.fit, r.bytes.len()),
                (want, true, SIZES[want]),
                "{target}"
            );
            assert!(
                r.tries <= 4 && r.tries == tried.len() && tried[0] == 0,
                "{tried:?}"
            );
        }
    }

    #[test]
    fn nothing_fits_gives_the_smallest_output() {
        let (r, tried) = run(100, false, SIZES);
        assert_eq!((r.step, r.fit, r.bytes.len()), (5, false, 200));
        assert_eq!(tried, vec![0, 3, 4, 5]);
        // Not monotone: the smallest output wins, wherever it was.
        let (r, _) = run(100, false, [1000, 900, 900, 150, 900, 900]);
        assert_eq!((r.step, r.fit, r.bytes.len()), (3, false, 150));
    }

    #[test]
    fn the_report_is_the_chosen_tries() {
        // Each try's report names its step; sizes are not monotone, so the
        // chosen try is neither the last nor always the same kind.
        let sized = |target: u64, sizes: [usize; 6]| {
            fit(target, false, |s| {
                let r = SaveReport {
                    images_jpeg: s,
                    ..SaveReport::default()
                };
                Ok((vec![0u8; sizes[s]], r))
            })
            .unwrap()
        };
        // Fits at 3 (tried first after 0), then 1 and 2 do not: the last
        // try is step 2, the report is step 3's.
        let r = sized(400, [1000, 900, 800, 400, 300, 200]);
        assert_eq!((r.step, r.fit, r.report.images_jpeg), (3, true, 3));
        // Nothing fits: the smallest, which is not the last try.
        let r = sized(100, [1000, 900, 900, 150, 900, 900]);
        assert_eq!((r.step, r.fit, r.report.images_jpeg), (3, false, 3));
        // The first try fits.
        let r = sized(1000, [1000, 900, 800, 400, 300, 200]);
        assert_eq!((r.step, r.report.images_jpeg), (0, 0));
    }

    #[test]
    fn grayscale_skips_lossless() {
        let (r, tried) = run(10_000, true, SIZES);
        assert_eq!((r.step, r.fit), (1, true));
        assert_eq!(tried, vec![3, 1]);
    }

    #[test]
    fn step_options() {
        let base = SaveOptions {
            subset_fonts: true,
            images: Some(ImageOptions::default()),
            ..SaveOptions::default()
        };
        let o = target_step_options(&base, 0, true);
        assert!(o.compress && o.subset_fonts && o.images.is_none() && !o.trim_vectors);
        let o = target_step_options(&base, 2, true);
        let i = o.images.unwrap();
        assert_eq!(
            (i.max_dpi, i.quality, i.min_ssim, i.bilevel),
            (Some(150), 85, Some(955), Some(300))
        );
        assert!(i.grayscale && o.trim_vectors && o.grayscale_content);
        assert_eq!(
            target_step_options(&base, 1, false).images.unwrap().bilevel,
            None
        );
    }
}
