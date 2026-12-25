# Quire site

A static page. No build step, no dependencies.

```
site/
  index.html        overview and comparison with MuPDF
  docs.html         how to install and use each package
  assets/styles.css all styles (light and dark themes are CSS variables at the top)
  assets/app.js     gathering demo, counters, comparison, table filter
  assets/theme.js   theme toggle, used by both pages
  favicon.svg
  og.jpg            Open Graph / social preview (1280×720)
  robots.txt
  sitemap.xml
  llms.txt          facts for answer engines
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

The only external request is Newsreader and IBM Plex from Google Fonts. Without them the page falls back to Palatino and Helvetica.

## Notes

- The theme toggle (auto, light, dark) stores the choice in `localStorage` under `quire-theme`.
- Numbers come from the private `quire-bench` harness, against MuPDF 1.28.6 (official npm package, used as a black box), December 2026. The two machine columns carry different Quire versions: linux-x64 is Quire 1.41.11 (published npm package) on a 4-core Intel Xeon cloud VM, Node 22.24.0; Apple M2 is Quire 1.39.4, Node 26.13.0, and was not rerun. The redaction and write-overlay rows are from the 1.39.1 linux-x64 run. The page’s machine control (`?os=linux`) switches replay times and the table rows that change. Default is M2. When updating them, change `index.html` and the `TIMES` object in `assets/app.js` together, and the version in `docs.html`.
- Canonical origin is `https://quire.simplystupidapps.com/`. Titles, Open Graph, JSON-LD, `sitemap.xml` and `llms.txt` all use it. If the domain changes, replace that origin in `index.html`, `docs.html`, `sitemap.xml`, `robots.txt` and `llms.txt`.
- `llms.txt` is the answer-engine file: short facts, disambiguation from other products named Quire, and links to docs. Keep its numbers in step with `index.html`.
