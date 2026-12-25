// What the browser and Node entries share: which files to load, and the CMaps
// inside a concatenated one.
import { encodings, manifest } from "./manifest.js";

/** The CMaps of a concatenated file: each ends after its `%%EOF` line. */
function split(bytes) {
  const cmaps = [];
  let start = 0;
  let line = 0;
  for (let i = 0; i < bytes.length; i++) {
    if (bytes[i] !== 0x0a) continue;
    if (String.fromCharCode(...bytes.subarray(line, line + 5)) === "%%EOF") {
      cmaps.push(bytes.slice(start, i + 1));
      start = i + 1;
    }
    line = i + 1;
  }
  if (start < bytes.length) cmaps.push(bytes.slice(start));
  return cmaps;
}

/**
 * The chosen collections' CID → Unicode maps, then their encoding CMaps, with
 * `read(file)` giving a file's bytes.
 */
export async function load(read, collections) {
  const chosen = (files) => Promise.all(Object.entries(files)
    .filter(([c]) => !collections || collections.includes(c))
    .map(([, f]) => read(f)));
  const [maps, groups] = await Promise.all([chosen(manifest), chosen(encodings)]);
  return maps.concat(groups.flatMap(split));
}
