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
- `img/`: screenshots of the real OS copied from `docs/`, the logo (`logo.svg`)
  and the favicon (`favicon.svg`).

The page forbids all scripts and anything from another site (its
Content-Security-Policy): keep it so.

The text comes from the main `README.md`: when a milestone lands,
update the `>status` and `>roadmap` sections, and copy its screenshot into `img/`.
