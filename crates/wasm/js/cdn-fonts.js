// The "cdn" font loader (D277): the files of the published font packages, from
// jsDelivr, which serves what is on npm. Nothing here runs unless the caller
// passes "cdn".

/**
 * package@version → slot → file → SHA-256 (base64). A published version never
 * changes, and `fetch` refuses a file that doesn't match its hash. After
 * publishing a new version of a package, update its entry
 * (missing-fonts.test.mjs compares it with fonts/).
 */
export const CDN_FONTS = {
  "@sahil_fruitwala/quire-pdf-fonts@1.0.1": {
    "sans": {
      "LiberationSans-Regular.ttf": "Rlm8DFjFAo3UiOySjUHZJl20PZtmn8FMqLCDLaynsUQ=",
    },
    "sans-bold": {
      "LiberationSans-Bold.ttf": "OXOqUFT7Rn3VYnJF09yC43vxb+B1dWFWpXBFWHE1FYI=",
    },
    "sans-italic": {
      "LiberationSans-Italic.ttf": "gwxfpgBQX7TBonG0JxxTxEuuQ/SSsqJA0OmKOno4ASE=",
    },
    "sans-bolditalic": {
      "LiberationSans-BoldItalic.ttf": "yA+n8v+g4B1Njc1qbR5D7aZlIi0bTbWX3eEXTEVgBs8=",
    },
    "serif": {
      "LiberationSerif-Regular.ttf": "cFkDrhOC8BUPEV1vEKMPWy89at5knEdK/mNmw5F0+2U=",
    },
    "serif-bold": {
      "LiberationSerif-Bold.ttf": "nmbCXiCGh1a/EuskpSCkVScnyc0Qj1d/euM+PAEQ45w=",
    },
    "serif-italic": {
      "LiberationSerif-Italic.ttf": "6ur38rElROzeZCkMH6fsQD/3D9WLMTY3smVACyAkkkI=",
    },
    "serif-bolditalic": {
      "LiberationSerif-BoldItalic.ttf": "N5AQ6HQhqIP3u/p5NtI9/gJXpUzoUIGbdFVunyxhWoo=",
    },
    "mono": {
      "CourierPrime-Regular.otf": "Jrss44qpbNx2B3+9ZAF76zrcgXf4TsHmAVgx0Di8BYU=",
      "LiberationMono-Regular.ttf": "OV+lq41AyOujkM7VKHROp1p/aaq/Pmi2+SXKDjmic3A=",
    },
    "mono-bold": {
      "CourierPrime-Bold.otf": "pBSwbAGO1LZcQH2gWsVPk82vN1VwSAt+RmIg227cXOA=",
      "LiberationMono-Bold.ttf": "YmZV6U3YLz9CVJ2vmVySGwkV+oqx9Lg5VZ6IkupB0kA=",
    },
    "mono-italic": {
      "CourierPrime-Italic.otf": "7QO7FqEIi4XWGztFiMhowyNqqElOpPPHB6FrWhxxZKQ=",
      "LiberationMono-Italic.ttf": "pxssJcidoFzw58Tbuo1HP96tCxga5WFlIXdH0sHzkhU=",
    },
    "mono-bolditalic": {
      "CourierPrime-BoldItalic.otf": "BNgONNC0mXGTbdTf3xOBnUFX/dJ96IzcUVhYiDlH17k=",
      "LiberationMono-BoldItalic.ttf": "FesWGVPj7Mf8BaP+yKWeD04KVKTjdXNq346Y1lmB+BM=",
    },
    "symbol": {
      "NotoSansMath-Regular.subset.ttf": "1psd3nAhbe+5CLvt0cWoBKSsQlhhTzx7b93kSSkNrg0=",
      "NotoSansSymbols-Regular.subset.ttf": "cc2Um0Bk8gVtckviTnIhjCYezD/gHYoEHAhG3H1SXSE=",
    },
    "dingbats": {
      "NotoSansSymbols2-Regular.subset.ttf": "Vcu5XKT79hnsCIwiYUC5V4KZGU8KBnTcudsnpL+gZTA=",
    },
  },
  "@sahil_fruitwala/quire-pdf-fonts-cjk@1.0.1": {
    "cjk-japanese": {
      "NotoSansJP-Regular.otf": "3/cjulnVfRNnZKBLmy0DIFVE9814WnEUQtbS0IWsUHM=",
    },
    "cjk-korean": {
      "NotoSansKR-Regular.otf": "aZdaCshHJxeHCu/qsKTVJzkwjZCFa5lVMTsq1eAUjWg=",
    },
    "cjk-simplified": {
      "NotoSansSC-Regular.otf": "+qbJ32UhFt3nidNRNZ89fl0ihaKyofBKLXJE33BtXqk=",
    },
    "cjk-traditional": {
      "NotoSansTC-Regular.otf": "W6sMs8HPid3gfEqVpAVLGVr7z+eE1p11w0B4BxIjdTc=",
    },
  },
};

const CDN = "https://cdn.jsdelivr.net/npm/";

/**
 * A `FontLoader`: `{ slot: Uint8Array[] }` for the slots asked for. `cdn` is
 * where the packages are.
 */
export async function loadCdnFonts({ slots }, cdn = CDN) {
  const out = {};
  await Promise.all(Object.entries(CDN_FONTS).flatMap(([pkg, bySlot]) => slots.filter((s) => bySlot[s]).map(async (slot) => {
    out[slot] = await Promise.all(Object.entries(bySlot[slot]).map(async ([file, hash]) => {
      try {
        // Say nothing about the page or the person that asks.
        const r = await fetch(`${cdn}${pkg}/${file}`, { integrity: `sha256-${hash}`, credentials: "omit", referrerPolicy: "no-referrer" });
        if (!r.ok) throw new Error(r.status);
        return new Uint8Array(await r.arrayBuffer());
      } catch (e) {
        // With `integrity`, `fetch` itself rejects an error page.
        throw new Error(`could not fetch ${file} from jsDelivr: ${e?.cause?.message ?? e?.message ?? e}`, { cause: e });
      }
    }));
  })));
  return out;
}
