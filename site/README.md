# Quire site

A static page. No build step, no dependencies.

```
site/
  index.html        page markup
  assets/styles.css all styles (light and dark themes are CSS variables at the top)
  assets/app.js     scroll story, counters, comparison, table filter, theme toggle
  favicon.svg
  robots.txt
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

The only external request is the Inter font from Google Fonts. Without it the page falls back to the system font (SF Pro on Apple devices).

## Notes

- The theme toggle (auto, light, dark) stores the choice in `localStorage` under `quire-theme`.
- Numbers come from a benchmark of Quire 1.25.0 against MuPDF 1.28.6 (official npm package, used as a black box) on Node 22, Linux: 1,000 real-world PDFs from the tier-C set and a synthetic 272 MB scan. The lossy and 1-bit scan rows are still from the earlier Quire 1.0.0 vs filemite run. The page lists the caveats.
- Before launch, add a canonical URL and an `og:image` to `index.html` once you know the domain.
