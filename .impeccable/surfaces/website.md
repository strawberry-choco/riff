# Website — chosen direction and production notes

Target: `site/index.html` (static marketing site).
Mode: Persuade. Audience: hoarders/archivers with 100k–1M tracks across drives.
Chosen: **01 — The Listening Room** (of four built directions; 02–04 removed from `site/`).
Seed: none (unavailable — concept-seed launcher failed; directions authored directly).

## Direction contract — The Listening Room

THESIS: The website is riff's own room, open. Refuses the SaaS landing template; the product interface is the page's grammar, not a screenshot dropped into a hero.
OWN-WORLD: Warm charcoal ladder (#0e0d0c → #282521), one amber lamp (#f0821e), IBM Plex Sans, hairline rules, 6px controls. Chrome is a fixed 56px titlebar, a left tool rail, a fixed download button in the titlebar, and a full download section at the bottom with a platform table.
STORY: This is a serious, quiet tool for a serious collection; it will not touch my files. I can download it for my platform.
FIRST VIEWPORT: Fixed titlebar + left rail. Stage holds the 62px headline, a plain promise, two actions, and the real library screenshot in a hairline frame. Download section pinned bottom with platform notes links and a platform table.
FORM: App-as-page. Density, rows, rails, no cards, no centred hero.
SIGNATURE: Amber lamp handoff across the rail via scroll spy; brand bars rise once on load. One authored moment.

## Production decisions

- Single page at `site/index.html`; stylesheet `site/css/site.css`; no build step.
- Facts mirror README / docs/product/features.md. Fidelity Passport, duplicate group and Library Path labels are synthetic and labelled.
- Download buttons link to GitHub Releases; client-side OS detection only appends the OS to the label (hidden under 520px).
- Fonts: IBM Plex Sans Regular/Medium/SemiBold subset to Latin WOFF2 (~21 KB each) with OFL.txt kept beside them.
- Screenshots: lossless WebP copies of docs/assets/readme/*.png; hero image preloaded with fetchpriority=high.
- Metadata: title, description, OG/Twitter tags, 1200x630 og.png, 180px touch icon, SVG favicon, robots.txt.
- Accessibility: skip link, landmarks, one h1, aria-current on the rail, visible focus violet, reduced-motion zeroing, forced-colors rules, WCAG-checked contrast.
- Hosting: `.github/workflows/pages.yml` deploys `site/` to GitHub Pages at https://strawberry-choco.github.io/riff/ on pushes touching `site/` or the workflow, plus `workflow_dispatch`. One-time repository setting: Pages → Source → GitHub Actions (cannot be enabled with GITHUB_TOKEN).
- Absolute URLs: canonical, og:url, og:image, twitter:image, robots.txt sitemap and sitemap.xml all use the Pages URL; update together if a custom domain replaces it.
- Extension of the established app world: DESIGN.md is not rewritten.
