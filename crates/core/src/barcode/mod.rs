//! Barcodes: making them ([`Barcode`]) and finding them in images and
//! pages ([`read_barcodes`], [`Document::page_barcodes`]).
//!
//! The symbologies themselves come from `rxing`. It can panic on some
//! input, so text is checked before it gets there and every call into it
//! is caught (D14).
//!
//! [`Document::page_barcodes`]: crate::document::Document::page_barcodes

mod create;
mod datamatrix;
mod locate;
mod read;
mod rule_out;

use std::panic::{AssertUnwindSafe, catch_unwind};

use rxing::BarcodeFormat;

pub use create::{Barcode, BarcodeCorrection, BarcodeOptions};
pub use read::{BarcodeReadOptions, FoundBarcode, read_barcodes};

/// A barcode symbology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BarcodeKind {
    Aztec,
    /// Its text includes the start and stop letters (A–D).
    Codabar,
    Code39,
    Code93,
    Code128,
    /// GS1 DataBar (RSS-14); read only.
    DataBar,
    /// GS1 DataBar Expanded; read only.
    DataBarExpanded,
    DataMatrix,
    Ean8,
    Ean13,
    /// Interleaved 2 of 5. Only codes of 6 digits or more are read back.
    Itf,
    /// Read only.
    MaxiCode,
    /// Read only.
    MicroQrCode,
    Pdf417,
    QrCode,
    /// Rectangular Micro QR; read only.
    RmQrCode,
    UpcA,
    UpcE,
}

impl BarcodeKind {
    /// Every kind.
    pub const ALL: &[BarcodeKind] = &[
        BarcodeKind::Aztec,
        BarcodeKind::Codabar,
        BarcodeKind::Code39,
        BarcodeKind::Code93,
        BarcodeKind::Code128,
        BarcodeKind::DataBar,
        BarcodeKind::DataBarExpanded,
        BarcodeKind::DataMatrix,
        BarcodeKind::Ean8,
        BarcodeKind::Ean13,
        BarcodeKind::Itf,
        BarcodeKind::MaxiCode,
        BarcodeKind::MicroQrCode,
        BarcodeKind::Pdf417,
        BarcodeKind::QrCode,
        BarcodeKind::RmQrCode,
        BarcodeKind::UpcA,
        BarcodeKind::UpcE,
    ];

    /// The kind's name, such as `"qrcode"`.
    pub fn as_str(self) -> &'static str {
        match self {
            BarcodeKind::Aztec => "aztec",
            BarcodeKind::Codabar => "codabar",
            BarcodeKind::Code39 => "code39",
            BarcodeKind::Code93 => "code93",
            BarcodeKind::Code128 => "code128",
            BarcodeKind::DataBar => "databar",
            BarcodeKind::DataBarExpanded => "databarexpanded",
            BarcodeKind::DataMatrix => "datamatrix",
            BarcodeKind::Ean8 => "ean8",
            BarcodeKind::Ean13 => "ean13",
            BarcodeKind::Itf => "itf",
            BarcodeKind::MaxiCode => "maxicode",
            BarcodeKind::MicroQrCode => "microqrcode",
            BarcodeKind::Pdf417 => "pdf417",
            BarcodeKind::QrCode => "qrcode",
            BarcodeKind::RmQrCode => "rmqrcode",
            BarcodeKind::UpcA => "upca",
            BarcodeKind::UpcE => "upce",
        }
    }

    /// The kind with this [name](Self::as_str).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == name)
    }

    /// Whether [`Barcode::new`] can make this kind.
    pub fn can_create(self) -> bool {
        !matches!(
            self,
            BarcodeKind::DataBar
                | BarcodeKind::DataBarExpanded
                | BarcodeKind::MaxiCode
                | BarcodeKind::MicroQrCode
                | BarcodeKind::RmQrCode
        )
    }

    /// Whether this is a linear (bars) symbology rather than a 2D one.
    pub fn is_linear(self) -> bool {
        !matches!(
            self,
            BarcodeKind::Aztec
                | BarcodeKind::DataMatrix
                | BarcodeKind::MaxiCode
                | BarcodeKind::MicroQrCode
                | BarcodeKind::Pdf417
                | BarcodeKind::QrCode
                | BarcodeKind::RmQrCode
        )
    }

    fn format(self) -> BarcodeFormat {
        match self {
            BarcodeKind::Aztec => BarcodeFormat::AZTEC,
            BarcodeKind::Codabar => BarcodeFormat::CODABAR,
            BarcodeKind::Code39 => BarcodeFormat::CODE_39,
            BarcodeKind::Code93 => BarcodeFormat::CODE_93,
            BarcodeKind::Code128 => BarcodeFormat::CODE_128,
            BarcodeKind::DataBar => BarcodeFormat::RSS_14,
            BarcodeKind::DataBarExpanded => BarcodeFormat::RSS_EXPANDED,
            BarcodeKind::DataMatrix => BarcodeFormat::DATA_MATRIX,
            BarcodeKind::Ean8 => BarcodeFormat::EAN_8,
            BarcodeKind::Ean13 => BarcodeFormat::EAN_13,
            BarcodeKind::Itf => BarcodeFormat::ITF,
            BarcodeKind::MaxiCode => BarcodeFormat::MAXICODE,
            BarcodeKind::MicroQrCode => BarcodeFormat::MICRO_QR_CODE,
            BarcodeKind::Pdf417 => BarcodeFormat::PDF_417,
            BarcodeKind::QrCode => BarcodeFormat::QR_CODE,
            BarcodeKind::RmQrCode => BarcodeFormat::RECTANGULAR_MICRO_QR_CODE,
            BarcodeKind::UpcA => BarcodeFormat::UPC_A,
            BarcodeKind::UpcE => BarcodeFormat::UPC_E,
        }
    }

    fn from_format(format: BarcodeFormat) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.format() == format)
    }
}

/// Run a call into `rxing`, or `None` if it panicked. No panic hook is
/// touched: that is the application's. (Where panics abort, as on wasm,
/// this catches nothing, so input is checked first.)
fn guard<T>(call: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(call)).ok()
}
