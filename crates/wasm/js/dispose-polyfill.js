// Safari lacks Symbol.dispose; the wasm-bindgen glue only attaches
// [Symbol.dispose] when the symbol exists at load time.
Symbol.dispose ??= Symbol("Symbol.dispose");
Symbol.asyncDispose ??= Symbol("Symbol.asyncDispose");
