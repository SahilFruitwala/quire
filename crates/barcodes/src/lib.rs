//! Making and reading barcodes (D298) as a WebAssembly module of its own. It
//! ships in the codecs package, `@sahil_fruitwala/quire-pdf-codecs/barcodes`,
//! because the main module has no room for it.

use quire_pdf::{
    Barcode, BarcodeCorrection, BarcodeKind, BarcodeOptions, BarcodeReadOptions, Error, ErrorKind,
    read_barcodes,
};
use wasm_bindgen::prelude::*;

/// Engine errors cross as JSON strings, as in the main module; the JS
/// wrapper parses them into a `QuireError`.
fn to_js_err(e: Error) -> JsValue {
    let quote = |s: &str| {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '"' | '\\' => out.extend(['\\', c]),
                c if u32::from(c) < 0x20 => out.push(' '),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    };
    // The only kinds making and reading barcodes give.
    let code = match e.kind {
        ErrorKind::InvalidArgument => "invalid-argument",
        ErrorKind::Unsupported => "unsupported",
        _ => "internal",
    };
    JsValue::from_str(&format!(
        "{{\"code\":{},\"msg\":{}}}",
        quote(code),
        quote(e.message())
    ))
}

fn kind(name: &str) -> Result<BarcodeKind, JsValue> {
    BarcodeKind::from_name(name).ok_or_else(|| {
        to_js_err(Error::new(
            ErrorKind::InvalidArgument,
            format!("unknown barcode kind '{name}'"),
        ))
    })
}

/// A made barcode: its modules, for the JS side to draw.
#[wasm_bindgen]
pub struct Made(Barcode);

#[wasm_bindgen]
impl Made {
    #[wasm_bindgen(getter)]
    pub fn text(&self) -> String {
        self.0.text().to_owned()
    }

    #[wasm_bindgen(getter)]
    pub fn width(&self) -> u32 {
        self.0.width()
    }

    #[wasm_bindgen(getter)]
    pub fn height(&self) -> u32 {
        self.0.height()
    }

    #[wasm_bindgen(getter)]
    pub fn linear(&self) -> bool {
        self.0.kind().is_linear()
    }

    /// Row by row, 1 for dark.
    pub fn modules(&self) -> Vec<u8> {
        self.0.modules()
    }

    /// The dark modules as rectangles, four numbers each: `x0 y0 x1 y1`.
    pub fn blocks(&self) -> Vec<u32> {
        self.0.blocks().into_iter().flatten().collect()
    }
}

/// `correction`: 0 to 3 for low to high.
#[wasm_bindgen(js_name = createBarcode)]
pub fn create_barcode(
    name: &str,
    text: &str,
    correction: Option<u8>,
    quiet_zone: Option<u32>,
) -> Result<Made, JsValue> {
    let correction = correction.map(|c| match c {
        0 => BarcodeCorrection::Low,
        1 => BarcodeCorrection::Medium,
        2 => BarcodeCorrection::Quartile,
        _ => BarcodeCorrection::High,
    });
    let options = BarcodeOptions {
        correction,
        quiet_zone,
    };
    Barcode::new(kind(name)?, text, &options)
        .map(Made)
        .map_err(to_js_err)
}

/// The barcodes in a gray image, as flat columns: kinds, texts, and four
/// numbers a rect.
#[wasm_bindgen(getter_with_clone)]
pub struct Found {
    pub kinds: Vec<String>,
    pub texts: Vec<String>,
    pub rects: Vec<f64>,
}

#[wasm_bindgen(js_name = readBarcodes)]
pub fn read(
    gray: &[u8],
    width: u32,
    height: u32,
    kinds: Vec<String>,
    max: Option<u32>,
) -> Result<Found, JsValue> {
    let mut options = BarcodeReadOptions {
        kinds: kinds.iter().map(|k| kind(k)).collect::<Result<_, _>>()?,
        ..BarcodeReadOptions::default()
    };
    if let Some(max) = max {
        options.max = max as usize;
    }
    let found = read_barcodes(gray, width, height, &options).map_err(to_js_err)?;
    Ok(Found {
        kinds: found.iter().map(|f| f.kind.as_str().to_owned()).collect(),
        texts: found.iter().map(|f| f.text.clone()).collect(),
        rects: found
            .iter()
            .flat_map(|f| [f.rect.x0, f.rect.y0, f.rect.x1, f.rect.y1])
            .collect(),
    })
}
