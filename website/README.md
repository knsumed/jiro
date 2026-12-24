# arcane website

A one-page static site for arcane, in the look of the OS itself (colours, font,
1-px borders, `>label` headings and the wallpaper of `docs/mockups/desktop.html`).

Open `index.html` in a browser; nothing to build. Any static host works
(GitHub Pages: publish this folder).

- `index.html`: the page. Sections: hero, about, screens, pieces, status,
  try it (QEMU and USB stick), roadmap, footer.
- `style.css`: all the styles. No framework, no web fonts, no JavaScript,
  no tracking. The font is DejaVu Sans Mono when installed, else the
  system monospace font.
- `img/`: screenshots of the real OS copied from `docs/` (`m*.png`), the tabi
  browser mockup (`mockup-tabi.jpg`, labelled as a mockup on the page),
  the logo (`logo.svg`) and the favicon (`favicon.svg`).

The text comes from the main `README.md` and
`docs/superpowers/specs/2026-12-16-jiro-roadmap.md`: when a milestone lands,
update the `>status` and `>roadmap` sections, and copy its screenshot into `img/`.
