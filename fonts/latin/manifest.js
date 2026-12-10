// Font files per slot (registerFont in @sahil_fruitwala/quire-pdf), tried in order.
export const manifest = {
  "sans": ["LiberationSans-Regular.ttf"],
  "sans-bold": ["LiberationSans-Bold.ttf"],
  "sans-italic": ["LiberationSans-Italic.ttf"],
  "sans-bolditalic": ["LiberationSans-BoldItalic.ttf"],
  "serif": ["LiberationSerif-Regular.ttf"],
  "serif-bold": ["LiberationSerif-Bold.ttf"],
  "serif-italic": ["LiberationSerif-Italic.ttf"],
  "serif-bolditalic": ["LiberationSerif-BoldItalic.ttf"],
  // Courier Prime looks like Courier; Liberation Mono backs it for the
  // scripts it lacks (Greek, Cyrillic, more Latin).
  "mono": ["CourierPrime-Regular.otf", "LiberationMono-Regular.ttf"],
  "mono-bold": ["CourierPrime-Bold.otf", "LiberationMono-Bold.ttf"],
  "mono-italic": ["CourierPrime-Italic.otf", "LiberationMono-Italic.ttf"],
  "mono-bolditalic": ["CourierPrime-BoldItalic.otf", "LiberationMono-BoldItalic.ttf"],
  "symbol": ["NotoSansMath-Regular.subset.ttf", "NotoSansSymbols-Regular.subset.ttf"],
  "dingbats": ["NotoSansSymbols2-Regular.subset.ttf"],
};
