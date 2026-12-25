// Adobe's CID → Unicode CMaps (registerCidMap in @sahil_fruitwala/quire-pdf), by
// character collection.
export const manifest = {
  "Adobe-Japan1": "Adobe-Japan1-UCS2",
  "Adobe-GB1": "Adobe-GB1-UCS2",
  "Adobe-CNS1": "Adobe-CNS1-UCS2",
  "Adobe-Korea1": "Adobe-Korea1-UCS2",
  "Adobe-KR": "Adobe-KR-UCS2",
};

// Adobe's predefined code → CID CMaps (`90ms-RKSJ-H`, `GBK-EUC-H`, …), all of a
// character collection concatenated in one file. Adobe-KR has none.
export const encodings = {
  "Adobe-Japan1": "Adobe-Japan1-encodings",
  "Adobe-GB1": "Adobe-GB1-encodings",
  "Adobe-CNS1": "Adobe-CNS1-encodings",
  "Adobe-Korea1": "Adobe-Korea1-encodings",
};
