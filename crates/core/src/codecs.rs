//! Image decoders the renderer can call but that may live elsewhere (D68,
//! D112): built in behind a Cargo feature, supplied by the caller (the
//! WASM build takes them from the optional codecs module), or left out.
//! Without a decoder, images in that codec aren't drawn.

use std::fmt;
use std::sync::Arc;

/// A decoded 1-bit image: `height` rows of `width.div_ceil(8)` bytes, most
/// significant bit first, 0 for black (DeviceGray samples, ISO 32000-1
/// §7.4.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bilevel {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// A JBIG2 decoder: the embedded stream's bytes and its `/JBIG2Globals`
/// stream's bytes (empty when there is none) to the page. `None` when the
/// data can't be decoded.
pub type Jbig2Decoder = dyn Fn(&[u8], &[u8]) -> Option<Bilevel> + Send + Sync;

/// The optional image decoders a render may use. The default is every
/// decoder built into this crate: JBIG2 with the `jbig2` feature (on by
/// default), else none. Cheap to clone.
#[derive(Clone)]
pub struct Codecs {
    jbig2: Option<Arc<Jbig2Decoder>>,
}

impl Codecs {
    /// No optional decoders: such images aren't drawn.
    pub const fn none() -> Codecs {
        Codecs { jbig2: None }
    }

    /// The decoders built into this crate (see [`Codecs`]).
    pub fn builtin() -> Codecs {
        // One shared instance, so default options compare equal.
        #[cfg(feature = "jbig2")]
        let jbig2: Option<Arc<Jbig2Decoder>> = {
            static JBIG2: std::sync::OnceLock<Arc<Jbig2Decoder>> = std::sync::OnceLock::new();
            Some(Arc::clone(JBIG2.get_or_init(|| {
                Arc::new(|data: &[u8], globals: &[u8]| {
                    crate::jbig2::decode(data, (!globals.is_empty()).then_some(globals))
                })
            })))
        };
        #[cfg(not(feature = "jbig2"))]
        let jbig2 = None;
        Codecs { jbig2 }
    }

    /// Use `f` for JBIG2 data, in place of any other.
    pub fn with_jbig2(
        mut self,
        f: impl Fn(&[u8], &[u8]) -> Option<Bilevel> + Send + Sync + 'static,
    ) -> Codecs {
        self.jbig2 = Some(Arc::new(f));
        self
    }

    /// Leave JBIG2 images undrawn.
    pub fn without_jbig2(mut self) -> Codecs {
        self.jbig2 = None;
        self
    }

    /// Whether a JBIG2 decoder is set.
    pub fn has_jbig2(&self) -> bool {
        self.jbig2.is_some()
    }

    pub(crate) fn jbig2(&self, data: &[u8], globals: &[u8]) -> Option<Bilevel> {
        self.jbig2.as_ref().and_then(|f| f(data, globals))
    }
}

impl Default for Codecs {
    fn default() -> Codecs {
        Codecs::builtin()
    }
}

impl fmt::Debug for Codecs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Codecs")
            .field("jbig2", &self.jbig2.is_some())
            .finish()
    }
}

impl PartialEq for Codecs {
    /// Equal when they use the same decoders.
    fn eq(&self, other: &Codecs) -> bool {
        match (&self.jbig2, &other.jbig2) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}
