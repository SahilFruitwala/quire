//! Quire PDF engine core.

mod agl;
pub mod annot_edit;
mod annot_ext;
pub mod annots;
pub mod attachments;
#[cfg(feature = "barcodes")]
pub mod barcode;
mod ccitt;
mod clean;
pub mod cms;
pub mod codecs;
mod compress;
pub mod content;
pub mod create;
pub mod crypt;
mod deflate_small;
mod der;
pub mod document;
#[cfg(feature = "docx")]
mod docx;
pub mod draw;
pub mod encrypt;
pub mod error;
pub mod extract;
pub mod fields;
pub mod fill;
pub mod filters;
pub mod flate;
pub mod flatten;
pub mod font;
mod fontprog;
mod fontsubset;
pub mod formats;
mod glyphnames;
mod history;
mod idhash;
mod images;
#[cfg(feature = "font-instructions")]
pub mod instructions;
#[cfg(feature = "jbig2")]
pub mod jbig2;
#[cfg(feature = "jpx")]
pub mod jpx;
pub mod labels;
pub mod layers;
pub mod layout;
pub mod lexer;
pub mod limits;
pub mod links;
#[cfg(feature = "tables")]
mod markdown;
mod md5;
pub mod merge;
pub mod metadata;
pub mod object;
pub mod objstm;
pub mod organize;
pub mod outline;
mod packed;
pub mod pagetree;
mod palette;
pub mod parser;
mod partial;
mod recolor;
pub mod redact;
pub mod render;
mod saslprep;
#[cfg(feature = "shaping")]
pub mod shaping;
pub mod sign;
mod sortkey;
pub mod stamp;
mod std14;
#[cfg(feature = "tables")]
pub mod tables;
pub mod target;
pub mod text;
pub mod textdraw;
mod ttf;
mod unicode;
pub mod vectors;
#[cfg(feature = "signatures")]
pub mod verify;
pub mod wire;
mod work;
pub mod writer;
pub mod xref;
mod zipout;

pub use annot_edit::AnnotInfo;
pub use annots::{AnnotKind, Annotation, LineEnd, Point, STAMP_NAMES};
pub use attachments::{AttachOptions, Attachment, AttachmentSource};
#[cfg(feature = "barcodes")]
pub use barcode::{
    Barcode, BarcodeCorrection, BarcodeKind, BarcodeOptions, BarcodeReadOptions, FoundBarcode,
    read_barcodes,
};
pub use cms::{DigestAlgorithm, KeyType};
pub use codecs::{
    Bilevel, Codecs, FontInstructions, JpxImage, JpxOptions, JpxSpace, PlacedGlyphs, Shaper,
};
pub use content::Rect;
pub use create::{
    ImageFormat, ImageInfo, ImagesOptions, PageSize, image_info, image_info_with, images_to_pdf,
};
pub use document::{Document, OpenOptions};
#[cfg(feature = "docx")]
pub use docx::{
    Docx, DocxLayout, DocxMode, DocxOptions, DocxPage, DocxRegion, DocxWarning, DocxWriter,
};
// What the WebAssembly module of the converter also needs (D315).
#[cfg(feature = "docx")]
#[doc(hidden)]
pub use docx::{picture_file, picture_window};
pub use draw::{Color, DrawMode, DrawResult, Drawing, FillRule};
pub use encrypt::{EncryptMethod, Encryption, Permissions};
pub use error::{Diagnostics, Error, ErrorKind, LimitKind, Result, Warning, WarningCode};
pub use extract::{
    ExtractImageOptions, ExtractedFont, ExtractedImage, FontEntry, FontFormat, ImageEntry,
    ImageFile, ImageWarning,
};
pub use fields::{NewField, NewFieldKind};
pub use fill::{FieldInfo, FieldKind, FieldValue};
pub use flatten::{AnnotFlatten, FlattenOptions, FlattenReport, FlattenSummary};
pub use images::{ImageJob, ImageOptions, run_image_job};
pub use labels::{LabelStyle, PageLabelRange};
pub use layers::Layer;
pub use layout::{ImposeOptions, PageBox, Resize, impose};
pub use limits::Limits;
pub use links::Link;
#[cfg(feature = "docx")]
#[doc(hidden)]
pub use markdown::displayed_rect;
pub use merge::{MergeInput, MergeOptions, merge, merge_with};
pub use metadata::Metadata;
pub use object::{Dict, Name, ObjId, Object, PdfString, SharedBuf, Stream, StreamData};
pub use outline::{OutlineItem, OutlineTarget, View};
pub use pagetree::{Page, PageInfo, parse_page_ranges};
pub use parser::Parser;
pub use redact::{RedactOptions, Redaction};
pub use render::{
    FontSet, FontSlot, PixelFormat, Pixmap, PixmapLayout, RenderCache, RenderOptions,
};
pub use sign::{PreparedSignature, SignOptions};
pub use stamp::{ImageFit, ImageStamp, StampMode};
#[cfg(feature = "tables")]
pub use tables::{MarkdownOptions, Table, TableBorders, TableCell, TableOptions};
pub use target::{TARGET_LADDER, TargetOptions, TargetResult, TargetStep, target_step_options};
#[cfg(feature = "pattern-search")]
pub use text::pattern::{PatternOptions, TextPattern};
pub use text::{SearchOptions, TextBlock, TextChar, TextFont, TextLine, TextOptions, TextPage};
pub use textdraw::{DrawFont, DrawTextLayout, DrawTextOptions, FontId, TextAlign};
pub use unicode::CidMaps;
#[cfg(feature = "signatures")]
pub use verify::{SignatureReport, VerifyOptions, signatures_to_json, verify_signatures};
pub use writer::{DEFAULT_COMPRESS_LEVEL, SaveOptions, SaveReport, Sink};
pub use xref::{Xref, XrefEntry};

/// Engine version string.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Returns true if `bytes` start with a PDF header (`%PDF-`), allowing up to
/// 1024 bytes of leading junk as real-world readers do.
pub fn looks_like_pdf(bytes: &[u8]) -> bool {
    bytes
        .get(..bytes.len().min(1024 + 5))
        .is_some_and(|window| window.windows(5).any(|w| w == b"%PDF-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_header() {
        assert!(looks_like_pdf(b"%PDF-1.7\n"));
        assert!(looks_like_pdf(b"junk\r\n%PDF-2.0"));
        assert!(!looks_like_pdf(b"not a pdf"));
        assert!(!looks_like_pdf(b""));
    }
}
