# Quire site

A static page. No build step, no dependencies.

```
site/
  index.html         overview: what it does, key figures, packages, questions
  compare.html       comparison with MuPDF: environment, replay, tables, method
  docs.html          how to install and use each package
  assets/styles.css  all styles (colours are light-dark() variables at the top)
  assets/app.js      hero mark toggles and code Copy buttons (index, docs)
  assets/compare.js  replay and table filter (compare)
  assets/theme.js    theme toggle, used by all pages
  favicon.svg
  og.jpg             Open Graph / social preview (1280×720)
  robots.txt
  sitemap.xml
  llms.txt           facts for answer engines
```

## Preview

```sh
npx serve site        # or: python3 -m http.server -d site 8080
```

## Host

Upload the folder to any static host. Set the publish directory to `site`.

- **Vercel / Netlify / Cloudflare Pages:** framework "none", output directory `site`, no build command.
- **GitHub Pages:** serve the `site` folder from a branch or a workflow.
- **Any server:** copy the contents of `site/` to the web root.

The only external request is Schibsted Grotesk and JetBrains Mono from Google Fonts. Without them the page falls back to Helvetica and the system monospace.

## Notes

- The theme toggle (auto, light, dark) stores the choice in `localStorage` under `quire-theme`.
- Numbers come from the private `quire-bench` harness, December 2026, on a linux-x64 cloud VM (4-core Intel Xeon 2.10 GHz, 15 GB, Node 22.24.0): Quire 1.60.4 against MuPDF 1.28.6 (WebAssembly, official npm package) and, for the native rows, PyMuPDF 2.3 with MuPDF 1.28.7. MuPDF is used only as a black box.
- Where numbers live: written into the HTML of `index.html` (hero page, key figures, FAQ and its JSON-LD) and `compare.html` (replay default, table, feature list, method). Only the replay times are in `assets/compare.js`. The version also appears in `docs.html` and `llms.txt`.
- The 34-cell strip is on both `index.html` and `compare.html`; keep the two and the feature list in step.
- Old `index.html` links such as `#faster` or `#honest` are sent to `compare.html` by a small script in the head of `index.html`.
- Canonical origin is `https://quire.simplystupidapps.com/`. Titles, Open Graph, JSON-LD, `sitemap.xml` and `llms.txt` all use it. If the domain changes, replace that origin in `index.html`, `compare.html`, `docs.html`, `sitemap.xml`, `robots.txt` and `llms.txt`.
- `llms.txt` is the answer-engine file: short facts, disambiguation from other products named Quire, and links to docs. Keep its numbers in step with the pages.
