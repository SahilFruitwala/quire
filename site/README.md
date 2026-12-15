# Quire site

A static page. No build step, no dependencies.

```
site/
  index.html        overview and comparison with MuPDF
  docs.html         how to install and use each package
  assets/styles.css all styles (light and dark themes are CSS variables at the top)
  assets/app.js     scroll story, counters, comparison, table filter
  assets/theme.js   theme toggle, used by both pages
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
- Numbers come from the private `quire-bench` harness: Quire 1.39.4 against MuPDF 1.28.6 (official npm package, used as a black box) on Apple M2, Node 26.13.0, December 2026. Linux VPS results are pending. The page lists the method. When updating them, change `index.html` and the `D` object in `assets/app.js` together, and the version in `docs.html`.
- Before launch, add a canonical URL and an `og:image` to `index.html` once you know the domain.
