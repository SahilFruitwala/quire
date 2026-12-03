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
- Every number comes from a benchmark of filemite's MuPDF code against Quire 1.0.0 (Node 26, macOS), plus the project's decision log. Size and start-up were updated for Quire 1.25.0, and a 1.0.0 → 1.25.0 benchmark (`tests/harness/bench.mjs`, Node 22, Linux) is listed in the caveats. The page lists the caveats.
- Before launch, add a canonical URL and an `og:image` to `index.html` once you know the domain.
