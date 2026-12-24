// Draws Inter (https://rsms.me/inter, SIL Open Font License 1.1) into the
// letters of the glass look: jinxed/assets/ui-{13,13b,22b}.font, which
// jinxed/src/mac.rs reads. Run with node and the folder of Inter's woff2
// files (`npm pack inter-ui`, then its web/); needs Playwright's Chromium.
// The output is committed: the build does not run this.
//
// A file: the line's height, the baseline, the number of letters (u16), then
// for each letter: width (u8), where it starts (i8), how far the next one is
// (u16, 1/64 pixel), where its coverage starts (u32); then the coverage.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const out = path.join(__dirname, '..', 'jinxed', 'assets');
const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => String.fromCodePoint(a + i));
// The order of `index` in mac.rs.
const all = [...range(0x20, 0x7e), ...range(0xa0, 0xff), ...range(0x100, 0x17f), ...'‘’“”–—•…€™←→↑↓✓✕◦▪▾'];

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  for (const [name, file, px, h, base, chars] of [['ui-13', 'Inter-Medium', 13, 16, 12, all], ['ui-13b', 'Inter-SemiBold', 13, 16, 12, all], ['ui-22b', 'Inter-SemiBold', 22, 32, 24, all.slice(0, 95 + 96)]]) {
    const font = fs.readFileSync(path.join(process.argv[2], file + '.woff2')).toString('base64');
    const letters = await page.evaluate(async ([font, px, h, base, chars]) => {
      const face = new FontFace('ui', `url(data:font/woff2;base64,${font})`);
      document.fonts.add(await face.load());
      const c = document.createElement('canvas'); c.width = 80; c.height = h;
      const g = c.getContext('2d', { willReadFrequently: true }); g.font = `${px}px ui`; g.fillStyle = '#fff';
      return chars.map(ch => {
        g.clearRect(0, 0, 80, h); g.fillText(ch, 20, base);
        const d = g.getImageData(0, 0, 80, h).data;
        let x0 = 80, x1 = 0;
        for (let i = 0; i < 80 * h; i++) if (d[4 * i + 3]) { x0 = Math.min(x0, i % 80); x1 = Math.max(x1, i % 80 + 1); }
        const a = [];
        for (let y = 0; y < h; y++) for (let x = x0; x < x1; x++) a.push(d[4 * (y * 80 + x) + 3]);
        return { w: Math.max(0, x1 - x0), left: x1 ? x0 - 20 : 0, step: Math.round(g.measureText(ch).width * 64), a };
      });
    }, [font, px, h, base, chars]);
    const head = Buffer.alloc(4 + 8 * letters.length);
    head.writeUInt8(h, 0); head.writeUInt8(base, 1); head.writeUInt16LE(letters.length, 2);
    let at = head.length;
    letters.forEach((l, i) => { const o = 4 + 8 * i; head.writeUInt8(l.w, o); head.writeInt8(l.left, o + 1); head.writeUInt16LE(l.step, o + 2); head.writeUInt32LE(at, o + 4); at += l.a.length; });
    fs.writeFileSync(path.join(out, name + '.font'), Buffer.concat([head, ...letters.map(l => Buffer.from(l.a))]));
  }
  await browser.close();
})();
