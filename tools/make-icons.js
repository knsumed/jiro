// Draws root/arcane/system/icons/svg/*.svg (WhiteSur, GPL-3.0, and arcane's
// own: see the README.txt there) into the .icon files jinxed reads: "ICON", then 128x128
// pixels of blue, green, red (times the coverage) and coverage. Also the
// glass desktop's wallpaper, root/arcane/system/wallpaper.jpg. Run with
// node; needs Playwright's Chromium. The output is committed: the build does
// not run this. `node tools/make-icons.js view store`: only these icons.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const system = path.join(__dirname, '..', 'root', 'arcane', 'system');
const icons = path.join(system, 'icons');
const logo = fs.readFileSync(path.join(__dirname, '..', 'docs', 'logo', 'arcane-logo.svg'), 'utf8');
const rose = [...logo.matchAll(/ d="([^"]+)"/g)].map(m => m[1]).join(' ');
const box = logo.match(/viewBox="([^"]+)"/)[1].split(/[ ,]+/).map(Number);

function wallpaper([rose, box, w, h]) {
  const c = document.createElement('canvas'); c.width = w; c.height = h;
  const g = c.getContext('2d');
  const lin = (x0, y0, x1, y1, ...s) => { const l = g.createLinearGradient(x0, y0, x1, y1); s.forEach((c, i) => l.addColorStop(i / (s.length - 1), c)); return l; };
  const glow = (x, y, r, col) => { const l = g.createRadialGradient(x, y, 0, x, y, r); l.addColorStop(0, col + 'cc'); l.addColorStop(1, col + '00'); g.fillStyle = l; g.fillRect(0, 0, w, h); };
  const flower = (x, y, z, fill) => { g.save(); g.translate(x, y); g.scale(z / box[2], z / box[3]); g.translate(-box[0], -box[1]); g.fillStyle = fill; g.fill(new Path2D(rose), 'evenodd'); g.restore(); };
  g.fillStyle = lin(0, 0, w, h, '#071236', '#0d3a7c', '#1c78b8'); g.fillRect(0, 0, w, h);
  const z = Math.min(h * 1.02, w * .72), x = w * .64 - z / 2, y = h * .47 - z / 2;
  glow(x + z * .5, y + z * .45, z * .95, '#59d0f7');
  glow(w * .08, h * 1.02, h * .8, '#ff5d8f');
  glow(w, h * .02, h * .55, '#ffd27a');
  g.lineCap = 'round';
  for (const [a, b, c, d, wd, col] of [[-.05, .55, .5, -.1, 5, '#9fe4ff'], [.2, 1.05, 1.05, -.02, 9, '#bfefff'], [.235, 1.05, 1.05, .05, 2.5, '#ffe2a8'], [.62, 1.05, 1.05, .5, 13, '#2aa0dd']]) {
    g.strokeStyle = col; g.lineWidth = wd * h / 800; g.beginPath(); g.moveTo(a * w, b * h); g.lineTo(c * w, d * h); g.stroke();
  }
  flower(x + z * .03, y + z * .045, z, '#04123a88');
  g.save(); g.translate(x, y); g.scale(z / box[2], z / box[3]); g.translate(-box[0], -box[1]);
  g.fillStyle = lin(box[0], box[1], box[0] + box[2], box[1] + box[3], '#e8fbff', '#6fd6fb', '#2796dc', '#1a4fa8');
  g.fill(new Path2D(rose), 'evenodd'); g.restore();
  return c.toDataURL('image/jpeg', .9);
}

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 128, height: 128 } });
  const only = process.argv.slice(2);
  for (const f of fs.readdirSync(path.join(icons, 'svg')).filter(f => !only.length || only.includes(f.replace('.svg', '')))) {
    const svg = 'data:image/svg+xml;base64,' + fs.readFileSync(path.join(icons, 'svg', f)).toString('base64');
    const px = await page.evaluate(async src => {
      const i = new Image(); i.src = src; await i.decode();
      const c = document.createElement('canvas'); c.width = c.height = 128;
      const g = c.getContext('2d'); g.drawImage(i, 0, 0, 128, 128);
      return [...g.getImageData(0, 0, 128, 128).data];
    }, svg);
    const out = Buffer.alloc(px.length);
    for (let k = 0; k < px.length; k += 4) {
      const a = px[k + 3], m = v => Math.round(v * a / 255);
      out.set([m(px[k + 2]), m(px[k + 1]), m(px[k]), a], k);
    }
    fs.writeFileSync(path.join(icons, f.replace('.svg', '.icon')), Buffer.concat([Buffer.from('ICON'), out]));
  }
  if (!only.length) {
    const url = await page.evaluate(wallpaper, [rose, box, 1920, 1200]);
    fs.writeFileSync(path.join(system, 'wallpaper.jpg'), Buffer.from(url.split(',')[1], 'base64'));
  }
  await browser.close();
})();
