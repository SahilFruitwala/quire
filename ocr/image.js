// Pixel functions on 8-bit gray images, `{ data, width, height }`, rows with
// no padding. A rotation also gives `back`, the matrix [a, b, c, d, e, f]
// from a point of the result to the same point of the source:
// (x, y) → (a·x + c·y + e, b·x + d·y + f), y down.

export const IDENTITY = [1, 0, 0, 1, 0, 0];

export const apply = ([a, b, c, d, e, f], x, y) => [a * x + c * y + e, b * x + d * y + f];

/** The matrix that applies `inner`, then `outer`. */
export const compose = (outer, inner) => [
  ...apply([...outer.slice(0, 4), 0, 0], inner[0], inner[1]),
  ...apply([...outer.slice(0, 4), 0, 0], inner[2], inner[3]),
  ...apply(outer, inner[4], inner[5]),
];

/** `img` turned `turns` quarter turns clockwise. */
export function rotateQuarter({ data, width: w, height: h }, turns) {
  const k = ((turns % 4) + 4) % 4;
  if (k === 0) return { data, width: w, height: h, back: IDENTITY };
  const width = k === 2 ? w : h, height = k === 2 ? h : w;
  const out = new Uint8Array(w * h);
  // Where the source's first pixel goes, and the steps a column and a row on.
  const [first, column, row] = k === 1 ? [h - 1, width, -1] : k === 2 ? [w * h - 1, -1, -w] : [(w - 1) * width, -width, 1];
  for (let y = 0; y < h; y++) {
    for (let x = 0, to = first + y * row; x < w; x++, to += column) out[to] = data[y * w + x];
  }
  const back = k === 1 ? [0, -1, 1, 0, 0, h] : k === 2 ? [-1, 0, 0, -1, w, h] : [0, 1, -1, 0, w, 0];
  return { data: out, width, height, back };
}

/**
 * `img` turned `degrees` clockwise about its middle, bilinear, on a canvas
 * grown to keep the corners, white around it.
 */
export function rotate({ data, width: w, height: h }, degrees) {
  const a = (degrees * Math.PI) / 180, cos = Math.cos(a), sin = Math.sin(a);
  const width = Math.ceil(w * Math.abs(cos) + h * Math.abs(sin) - 1e-6);
  const height = Math.ceil(w * Math.abs(sin) + h * Math.abs(cos) - 1e-6);
  const back = [cos, -sin, sin, cos, w / 2 - (cos * width + sin * height) / 2, h / 2 + (sin * width - cos * height) / 2];
  const out = new Uint8Array(width * height).fill(255);
  const at = (x, y) => (x < 0 || y < 0 || x >= w || y >= h ? 255 : data[y * w + x]);
  for (let y = 0; y < height; y++) {
    // The source of the first pixel's middle; pixel (i, j)'s middle is at (i + ½, j + ½).
    let [u, v] = apply(back, 0.5, y + 0.5);
    u -= 0.5;
    v -= 0.5;
    for (let x = 0; x < width; x++, u += cos, v -= sin) {
      const i = Math.floor(u), j = Math.floor(v);
      if (i < -1 || j < -1 || i >= w || j >= h) continue;
      const fx = u - i, fy = v - j;
      const top = at(i, j) * (1 - fx) + at(i + 1, j) * fx;
      const bottom = at(i, j + 1) * (1 - fx) + at(i + 1, j + 1) * fx;
      out[y * width + x] = top * (1 - fy) + bottom * fy + 0.5;
    }
  }
  return { data: out, width, height, back };
}

/** `img` shrunk `n` times by averaging `n` × `n` blocks. */
export function downsample({ data, width: w, height: h }, n) {
  const width = Math.floor(w / n), height = Math.floor(h / n);
  const out = new Uint8Array(width * height);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      let sum = 0;
      for (let j = 0; j < n; j++) for (let i = 0; i < n; i++) sum += data[(y * n + j) * w + x * n + i];
      out[y * width + x] = Math.round(sum / (n * n));
    }
  }
  return { data: out, width, height };
}

/**
 * The tilt of `img`'s text lines in degrees clockwise, within ±5°, to 0.1°;
 * 0 when under 0.3° or no angle beats upright. Lines of text along an angle
 * make the dark pixels counted along it change sharply from row to row.
 */
export function findSkew(img) {
  const { data, width, height } = downsample(img, 4);
  const xs = [], ys = [], darkness = [];
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const v = data[y * width + x];
      if (v < 192) {
        xs.push(x);
        ys.push(y);
        darkness.push(255 - v);
      }
    }
  }
  const margin = Math.ceil(width * Math.tan((6 * Math.PI) / 180)) + 1;
  const rows = new Float64Array(height + 2 * margin);
  const score = (degrees) => {
    const slope = Math.tan((degrees * Math.PI) / 180);
    rows.fill(0);
    for (let i = 0; i < xs.length; i++) rows[margin + Math.round(ys[i] - xs[i] * slope)] += darkness[i];
    let sum = 0;
    for (let i = 1; i < rows.length; i++) sum += (rows[i] - rows[i - 1]) ** 2;
    return sum;
  };
  const upright = score(0);
  let best = 0, top = upright;
  const search = (from, step, count) => {
    for (let i = 0; i <= count; i++) {
      // In tenths, so the angles are exact decimals.
      const degrees = Math.round((from + i * step) * 10) / 10;
      const s = score(degrees);
      if (s > top) {
        best = degrees;
        top = s;
      }
    }
  };
  search(-5, 0.5, 20);
  search(best - 0.4, 0.1, 8);
  return Math.abs(best) >= 0.3 && top > upright ? best : 0;
}

/** `img` as the RGBA the engine takes. */
export function toRgba({ data, width, height }) {
  const out = new Uint8ClampedArray(width * height * 4).fill(255);
  for (let i = 0, j = 0; i < data.length; i++, j += 4) out[j] = out[j + 1] = out[j + 2] = data[i];
  return { data: out, width, height };
}
