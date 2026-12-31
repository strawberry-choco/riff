# riff website

The static marketing site for riff, in the "Listening Room" direction: the app's own
visual system carried onto the web. No build step, no framework, no runtime dependencies.

## Preview

```bash
python -m http.server 8000 --directory site
# http://127.0.0.1:8000/
```

Opening `site/index.html` directly also works; the page uses relative paths only.

## Files

```
site/
  index.html                     the whole page
  css/site.css                   styles, including @font-face and reduced-motion rules
  assets/mark.svg                brand mark (same file as the app's titlebar/tray mark)
  assets/icon-180.png            apple-touch-icon
  assets/og.png                  1200x630 social card
  assets/screens/*.webp          WebP demo screenshots: 640/960 px variants plus a lossless 1280 px
  assets/fonts/plex/*.woff2      IBM Plex Sans Regular/Medium/SemiBold, subset to Latin
  assets/fonts/plex/OFL.txt      SIL Open Font License for the subset fonts
  robots.txt
  sitemap.xml
```

## Editing notes

- **Facts come from the product docs.** `README.md`, `docs/product/features.md` and
  `docs/product/roadmap.md` are the source for every claim. Do not add testimonials,
  pricing, press or download figures — none exist.
- **Specimen data is labelled.** The Fidelity Passport rows, duplicate group and Library
  Path names are synthetic demo data, marked as such in the page.
- **Downloads** point at `https://github.com/strawberry-choco/riff/releases/latest/download/riff-<platform>`,
  the version-less alias the release workflow uploads beside every versioned file, so a
  link follows whichever release GitHub marks latest. The download buttons ship the
  Releases page as a fallback href; the inline script swaps in the detected OS's asset
  when it recognises one, and the Download column of the platform table lists every
  artifact directly for no-script and mobile cases. Install notes link to the anchors in
  the repository README.
- **URL and social card.** The site is published at
  `https://strawberry-choco.github.io/riff/`. `canonical`, `og:url`, `og:image`,
  `twitter:image`, `robots.txt` and `sitemap.xml` all use that URL. If a custom domain
  replaces it, update those entries together.
- **Screenshots.** Source PNGs live in `docs/assets/readme/`. The site ships lossless
  1280 px WebP copies plus 640 px and 960 px lossy WebP (quality 92) variants wired
  through `srcset`/`sizes`; the hero preload mirrors the same candidates. If the
  screenshots change, re-export all three widths at 1280x800 (16:10) and keep the
  `<link rel="preload" imagesrcset>` in step with the hero `<img>`.
- **Fonts.** `assets/fonts/plex/` holds Latin-subset WOFF2 files (about 21 KB each)
  generated from the repository's IBM Plex Sans TTFs. Keep `OFL.txt` beside them.
- **Theme.** Colours, type and spacing follow the app's tokens in `DESIGN.md`
  (warm near-black ladder, one amber lamp, focus violet, 6px controls, hairline rules).

## Deploying

`.github/workflows/pages.yml` publishes `site/` to GitHub Pages on every push to `master`
that touches `site/` or the workflow itself, and on a manual `workflow_dispatch`.

Published URL: **https://strawberry-choco.github.io/riff/**

One-time repository setup: **Settings → Pages → Build and deployment → Source: GitHub
Actions**. The workflow cannot enable Pages itself with `GITHUB_TOKEN`; once the source is
set, every push deploys without further changes. No build step runs — the `site/` folder
is uploaded as the Pages artifact exactly as committed.
