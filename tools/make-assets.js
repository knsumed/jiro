// Renders the icons and the logo of docs/mockups/desktop.html into 8-bit
// alpha masks for kiro: kiro/assets/<name>.a8 = width u16 LE, height u16 LE,
// then width*height bytes (0 = clear, 255 = solid). White on black, so the
// coverage is the red channel. Run with node; needs Playwright's Chromium.
// The output is committed: the build does not run this.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const out = path.join(__dirname, '..', 'kiro', 'assets');
const logoSvg = fs.readFileSync(path.join(__dirname, '..', 'docs', 'logo', 'jiro-logo.svg'), 'utf8');

const P20 = {
  files: '<path d="M2 5h6l1.5 1.5H18v10H2z"/>',
  jyu: '<rect x="2" y="3.5" width="16" height="13"/><path d="M5 8l3 2-3 2M10 13h5"/>',
  edit: '<path d="M3 17h3.5L16 7.5 12.5 4 3 13.5z"/><path d="M11 5.5l3.5 3.5"/>',
  browser: '<circle cx="10" cy="10" r="7.5"/><path d="M2.5 10h15M10 2.5c2 2.2 3 4.7 3 7.5s-1 5.3-3 7.5c-2-2.2-3-4.7-3-7.5s1-5.3 3-7.5z"/>',
  settings: '<path d="M3 6h8M15 6h2M3 14h2M9 14h8"/><rect x="11" y="4" width="4" height="4"/><rect x="5" y="12" width="4" height="4"/>',
  app: '<rect x="2" y="3.5" width="16" height="13"/><path d="M2 7.5h16"/>',
  paint: '<path d="M3 17c2.5 0 4-1 4-3.2L15.5 5.3l-1.8-1.8L5.2 12C3 12 3 14.5 3 17z"/><path d="M12.5 4.7l2.8 2.8"/>',
};

function svg(w, h, vb, stroke, body) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="${vb}" fill="none" stroke="#fff" stroke-width="${stroke}">${body}</svg>`;
}

const assets = {
  'icon-home': svg(40, 40, '0 0 40 40', 1.5, '<path d="M4 10h12l3 3h17v21H4z"/><path d="M14 27v-6l6-5 6 5v6z"/>'),
  'icon-system': svg(40, 40, '0 0 40 40', 1.5, '<path d="M4 10h12l3 3h17v21H4z"/><circle cx="20" cy="23" r="4.5"/><path d="M20 15v3M20 28v3M12 23h3M25 23h3"/>'),
  'icon-jyu': svg(40, 40, '0 0 40 40', 1.5, '<rect x="4" y="7" width="32" height="26"/><path d="M10 15l5 4-5 4M18 25h9"/>'),
  'vol': svg(16, 16, '0 0 16 16', 1.2, '<path d="M2 6v4h3l4 3V3L5 6z"/><path d="M11.5 5.5a3.5 3.5 0 0 1 0 5M13.5 3.5a6.5 6.5 0 0 1 0 9"/>'),
  'vol-off': svg(16, 16, '0 0 16 16', 1.2, '<path d="M2 6v4h3l4 3V3L5 6z"/><path d="M11 6l4 4M15 6l-4 4"/>'),
  'btn-min': svg(8, 8, '0 0 8 8', 1, '<path d="M1 6.5h6"/>'),
  'btn-max': svg(8, 8, '0 0 8 8', 1, '<rect x="1.5" y="1.5" width="5" height="5"/>'),
  'btn-close': svg(8, 8, '0 0 8 8', 1, '<path d="M1.5 1.5l5 5M6.5 1.5l-5 5"/>'),
  'restart': svg(12, 12, '0 0 12 12', 1.2, '<path d="M10 6a4 4 0 1 1-1.2-2.8"/><path d="M9.5 1v2.5H7"/>'),
  'shutdown': svg(12, 12, '0 0 12 12', 1.3, '<path d="M6 1v4.5"/><path d="M3.2 3a4 4 0 1 0 5.6 0"/>'),
};
for (const [name, body] of Object.entries(P20)) {
  assets[`menu-${name}`] = svg(18, 18, '0 0 20 20', 1.3, body);
  assets[`bar-${name}`] = svg(14, 14, '0 0 20 20', 1.5, body);
}
for (const size of [24, 40, 128]) {
  assets[`logo-${size}`] = logoSvg.replace('<svg ', `<svg width="${size}" height="${size}" `);
}

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  for (const [name, markup] of Object.entries(assets)) {
    const data = await page.evaluate(async (markup) => {
      const img = new Image();
      img.src = 'data:image/svg+xml;base64,' + btoa(markup);
      await img.decode();
      const c = document.createElement('canvas');
      c.width = img.width;
      c.height = img.height;
      const g = c.getContext('2d');
      g.fillStyle = '#000';
      g.fillRect(0, 0, c.width, c.height);
      g.drawImage(img, 0, 0);
      const px = g.getImageData(0, 0, c.width, c.height).data;
      const a = [];
      for (let i = 0; i < px.length; i += 4) a.push(px[i]);
      return { w: c.width, h: c.height, a };
    }, markup);
    const buf = Buffer.alloc(4 + data.a.length);
    buf.writeUInt16LE(data.w, 0);
    buf.writeUInt16LE(data.h, 2);
    Buffer.from(data.a).copy(buf, 4);
    fs.writeFileSync(path.join(out, `${name}.a8`), buf);
    console.log(`${name}.a8 ${data.w}x${data.h}`);
  }
  await browser.close();
})();
