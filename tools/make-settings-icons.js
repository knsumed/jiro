// Draws the icons of the settings' sections (arcane's own, MIT) into
// jinxed/assets/settings.icons: for each size, 24 then 48, each section in
// the order of SECTIONS (jinxed/src/settings.rs) as size x size pixels of
// blue, green, red (times the coverage) and coverage. Run with node; needs
// Playwright's Chromium. Give a .png as well to look at them. The output is
// committed: the build does not run this.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const W = 'fill="url(#white)"';
const L = (w, more = '') => `fill="none" stroke="url(#white)" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round" ${more}`;
const gear = (() => {
  // Eight teeth round a ring.
  const p = [];
  for (let i = 0; i < 8; i++) {
    for (const [r, a] of [[25, -13], [33, -8], [33, 8], [25, 13]]) {
      const t = (i * 45 + a) * Math.PI / 180;
      p.push(`${(50 + r * Math.sin(t)).toFixed(2)},${(50 - r * Math.cos(t)).toFixed(2)}`);
    }
  }
  return `M${p.join('L')}ZM50 39a11 11 0 1 0 .01 0Z`;
})();
const keys = [];
for (let y = 0; y < 2; y++) for (let x = 0; x < 5; x++) keys.push(`<rect x="${24.5 + x * 11}" y="${38 + y * 10}" width="7" height="6" rx="1.6"/>`);
const pins = [36, 50, 64].map(v => `M${v} 20V80M20 ${v}H80`).join('');

// Top and bottom of the tile, then the picture on it.
const icons = {
  appearance: ['#8f8bff', '#4a35d6', `<circle cx="50" cy="50" r="27" ${L(7)}/><path d="M50 23a27 27 0 0 1 0 54Z" ${W}/>`],
  taskbar: ['#5aa9ff', '#1450d2', `<rect x="19" y="24" width="62" height="52" rx="9" ${L(6.5)}/><rect x="29" y="56" width="42" height="12" rx="5" ${W}/><g fill="B"><circle cx="38" cy="62" r="2.6"/><circle cx="50" cy="62" r="2.6"/><circle cx="62" cy="62" r="2.6"/></g>`],
  display: ['#62dcff', '#0a84c9', `<rect x="17" y="23" width="66" height="44" rx="7" ${W}/><rect x="24" y="30" width="52" height="30" rx="2.5" fill="B"/><path d="M45 67h10l2 9H43Z" ${W}/><rect x="33" y="74" width="34" height="6" rx="3" ${W}/>`],
  sound: ['#ff7a9c', '#e0103f', `<path d="M20 41h11l16-14c2-1.6 4-.6 4 2v42c0 2.600-2 3.600-4 2L31 59H20c-2 0-3-1-3-3V44c0-2 1-3 3-3Z" ${W}/><path d="M60 40a14 14 0 0 1 0 20M68 32a25 25 0 0 1 0 36M76 24a36 36 0 0 1 0 52" ${L(6)}/>`],
  bluetooth: ['#4db1ff', '#0062ea', `<path d="M33 35 66 65 50 80V20L66 35 33 65" ${L(6.5)}/>`],
  wifi: ['#4db1ff', '#0062ea', `<path d="M17 43a47 47 0 0 1 66 0M28 55a31 31 0 0 1 44 0" ${L(8)}/><path d="M50 78 38.500 66a16.500 16.500 0 0 1 23 0Z" ${W} stroke="#fff" stroke-width="2" stroke-linejoin="round"/>`],
  drivers: ['#aab0c0', '#5b6072', `<path d="${pins}" ${L(5.5)}/><rect x="28" y="28" width="44" height="44" rx="7" ${W}/><rect x="39" y="39" width="22" height="22" rx="4" fill="B"/>`],
  account: ['#6fe58b', '#159a3e', `<circle cx="50" cy="37" r="15" ${W}/><path d="M21 77c0-15 13-22 29-22s29 7 29 22c0 2-1 3-3 3H24c-2 0-3-1-3-3Z" ${W}/>`],
  keyboard: ['#aab0c0', '#5b6072', `<rect x="16" y="29" width="68" height="42" rx="8" ${W}/><g fill="B">${keys.join('')}<rect x="33" y="58" width="34" height="6" rx="1.600"/></g>`],
  date: ['#ffbe4d', '#f07800', `<circle cx="50" cy="50" r="30" ${W}/><path d="M50 31v20l13 8" fill="none" stroke="B" stroke-width="6.500" stroke-linecap="round" stroke-linejoin="round"/>`],
  power: ['#ff8078', '#dc1f17', `<path d="M36 30a26 26 0 1 0 28 0M50 19v28" ${L(8.5)}/>`],
  services: ['#d08bff', '#7a24d4', `<path fill-rule="evenodd" d="${gear}" ${W} stroke="#fff" stroke-width="4" stroke-linejoin="round"/>`],
  about: ['#8fa3c4', '#3f5480', `<circle cx="50" cy="50" r="30" ${W}/><g fill="B"><circle cx="50" cy="36" r="4.600"/><rect x="45.800" y="45" width="8.400" height="22" rx="4"/></g>`],
  network: ['#4fd8c4', '#0b8f86', `<circle cx="50" cy="50" r="29" ${L(6.5)}/><ellipse cx="50" cy="50" rx="12.500" ry="29" ${L(5)}/><path d="M22 41H78M22 59H78" ${L(5)}/>`],
  privacy: ['#5fd0a0', '#12875a', `<rect x="17" y="33" width="44" height="35" rx="8" ${W}/><path d="M65 46 80 36c2-1 3 0 3 2v25c0 2-1 3-3 2L65 55Z" ${W} stroke="#fff" stroke-width="2" stroke-linejoin="round"/><circle cx="30" cy="45" r="4" fill="B"/>`],
  printers: ['#b0b6c4', '#6b7386', `<path d="M33 34V20h34v14" ${W}/><rect x="17" y="32" width="66" height="34" rx="8" ${W}/><rect x="31" y="52" width="38" height="29" rx="3" ${W} stroke="B" stroke-width="4"/><circle cx="71" cy="43" r="3.5" fill="B"/>`],
};

const svg = ([top, bottom, art]) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs>
<linearGradient id="tile" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${top}"/><stop offset="1" stop-color="${bottom}"/></linearGradient>
<linearGradient id="white" gradientUnits="userSpaceOnUse" x1="0" y1="18" x2="0" y2="82"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#e4ebf8"/></linearGradient>
<linearGradient id="edge" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".75"/><stop offset=".35" stop-color="#fff" stop-opacity=".12"/><stop offset="1" stop-color="#000" stop-opacity=".25"/></linearGradient>
<radialGradient id="shine" cx=".5" cy="0" r=".8"><stop offset="0" stop-color="#fff" stop-opacity=".38"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient>
<filter id="low" x="-20%" y="-20%" width="140%" height="150%"><feDropShadow dx="0" dy="2.500" stdDeviation="2" flood-color="#000" flood-opacity=".45"/></filter>
<filter id="near" x="-20%" y="-20%" width="140%" height="150%"><feDropShadow dx="0" dy="2.200" stdDeviation="1.600" flood-color="${bottom}" flood-opacity=".9"/></filter></defs>
<rect x="5" y="3" width="90" height="90" rx="22" fill="url(#tile)" filter="url(#low)"/><rect x="5" y="3" width="90" height="90" rx="22" fill="url(#shine)"/>
<rect x="6.500" y="4.500" width="87" height="87" rx="20.500" fill="none" stroke="url(#edge)" stroke-width="3"/>
<g filter="url(#near)" transform="translate(50 48) scale(.97) translate(-50 -50)">${art.replaceAll('"B"', `"${bottom}"`)}</g></svg>`;

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  const out = [];
  for (const size of [24, 48]) for (const icon of Object.values(icons)) {
    const px = await page.evaluate(async ([src, size]) => {
      const i = new Image(); i.src = src; await i.decode();
      const c = document.createElement('canvas'); c.width = c.height = size;
      const g = c.getContext('2d'); g.drawImage(i, 0, 0, size, size);
      return [...g.getImageData(0, 0, size, size).data];
    }, ['data:image/svg+xml;base64,' + Buffer.from(svg(icon)).toString('base64'), size]);
    for (let k = 0; k < px.length; k += 4) {
      const a = px[k + 3], m = v => Math.round(v * a / 255);
      out.push(m(px[k + 2]), m(px[k + 1]), m(px[k]), a);
    }
  }
  fs.writeFileSync(path.join(__dirname, '..', 'jinxed', 'assets', 'settings.icons'), Buffer.from(out));
  if (process.argv[2]) {
    await page.setViewportSize({ width: 7 * 130, height: 260 });
    await page.setContent(`<body style="margin:0;background:#1c1d24">${Object.values(icons).map(i => `<img width=120 style="margin:5px;float:left" src="data:image/svg+xml;base64,${Buffer.from(svg(i)).toString('base64')}">`).join('')}`);
    await page.screenshot({ path: process.argv[2] });
  }
  await browser.close();
})();
