// Renders kumi's picture and signature (docs/mockups/kumi.html) for
// arcane-boot for UEFI, which draws them as they are, scaled by whole
// numbers. Run with node; needs Playwright's Chromium. The output is
// committed: the build does not run this.
//  boot/efi/assets/kumi-picture.bin: width u16 LE, height u16 LE, colours
//    u8, colours * (r, g, b), then the pixels, 4 bits each (the colour's
//    index), two a byte, the left one in the high bits.
//  boot/efi/assets/kumi-sig.bin: width, height, then the columns where the
//    blue "T" starts, where the red "o" starts and where it ends (u16 LE
//    each), then width*height bytes of coverage (0 clear, 255 solid).
// The picture is the mock-up's (420x450, each pixel 2x2 at 1440x900) with
// 225 rows more above and below, where the cables go on, so that it fills
// any screen from 600 to 2400 high.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const out = path.join(__dirname, '..', 'boot', 'efi', 'assets');

function draw() {
  const BAY = [0,32,8,40,2,34,10,42,48,16,56,24,50,18,58,26,12,44,4,36,14,46,6,38,60,28,52,20,62,30,54,22,3,35,11,43,1,33,9,41,51,19,59,27,49,17,57,25,15,47,7,39,13,45,5,37,63,31,55,23,61,29,53,21];
  const hex = h => [1, 3, 5].map(i => parseInt(h.slice(i, i + 2), 16));
  const PAL = ['#d4d4cb', '#b9b9ae', '#f3f2ec', '#7a1f1f', '#4e1414', '#161616'];
  const W = 420, H = 900, DY = 225;
  const ROSE = 'M170 421 184 464 188 472 240 476 240 470 224 440 218 433 174 419Z M476 402 438 346 429 337 418 384 382 446 384 434 399 380 398 379 334 409 240 428 240 432 275 484 370 490 374 492 476 406Z M369 296 361 300 340 321 340 324 368 317Z M226 296 218 312 192 338 222 336 243 326 242 320Z M277 284 310 304 326 307 367 273 330 280 305 282 299 280 296 269 291 263 278 276Z M342 262 340 259 322 250 311 252 304 257 306 273 330 272 340 267Z M361 235 362 240 372 248 378 257 382 267 384 305 400 286 396 262 380 240Z M326 244 344 246 352 258 364 256 350 238 342 235 336 235Z M331 230 328 228 314 227 304 230 298 235 298 248 302 249 315 237Z M402 213 345 214 299 212 263 224 260 227 274 264 286 248 292 226 306 219 354 220 376 228 394 240 408 268 412 282 412 306 350 336 286 355 260 358 204 359 202 366 217 408 290 403 378 379 400 354 398 352 366 354 353 352 410 323 440 294 421 237Z M192 208 149 220 146 223 132 268 129 308 144 390 194 408 196 405 185 375 165 344 199 302 205 288 207 275 186 247 161 234 190 235 194 220Z M319 190 314 190 303 202 322 204 323 199Z M328 172 227 176 224 179 209 230 210 250 267 343 308 334 315 330 265 292 248 231 226 202 256 217 320 176 332 184 331 174Z M288 150 283 159 285 162 342 162 344 165 346 200 398 200 414 204 455 287 448 304 440 312 440 316 470 343 478 340 512 314 510 294 486 240 446 183 442 180 423 179 405 190 415 172 414 158 358 149Z';
  // The arcane logo (docs/logo/arcane-logo.svg) as a white mask.
  function logoMask(size) {
    const c = document.createElement('canvas'); c.width = c.height = size; const g = c.getContext('2d');
    g.scale(size/400,size/400);g.translate(-120,-120);g.fillStyle='#fff';g.fill(new Path2D(ROSE),'evenodd');
    return c;
  }
  function paint(mask, fill) { const c = document.createElement('canvas'); c.width = mask.width; c.height = mask.height; const g = c.getContext('2d'); g.drawImage(mask, 0, 0); g.globalCompositeOperation = 'source-in'; g.fillStyle = fill(g, c.width); g.fillRect(0, 0, c.width, c.height); return c; }
  function cable(g, pts, w, c) { g.strokeStyle = c; g.lineWidth = w; g.lineCap = 'round'; g.beginPath(); g.moveTo(pts[0], pts[1] + DY); for (let i = 2; i < pts.length; i += 6) { const p = pts.slice(i, i + 6); g.bezierCurveTo(p[0], p[1] + DY, p[2], p[3] + DY, p[4], p[5] + DY); } g.stroke(); }
  const s = document.createElement('canvas'); s.width = W; s.height = H; const g = s.getContext('2d');
  g.fillStyle = '#d4d4cb'; g.fillRect(0, 0, W, H);
  const r = g.createRadialGradient(250, 250 + DY, 40, 250, 250 + DY, 230); r.addColorStop(0, '#c4c4ba'); r.addColorStop(1, '#d4d4cb'); g.fillStyle = r; g.fillRect(0, 0, W, H);
  // Cables behind.
  cable(g, [420, 40, 300, 60, 120, 120, 150, 230], 3, '#161616');
  cable(g, [420, 120, 330, 140, 300, 200, 330, 260], 2, '#161616');
  const Z = 360, X = 60, Y = 90 + DY, m = logoMask(Z);
  g.drawImage(paint(m, () => '#b9b9ae'), X + 16, Y + 14); // flat cast shadow
  g.drawImage(paint(m, () => '#f3f2ec'), X - 2, Y - 2); // light edge
  g.drawImage(paint(m, () => '#161616'), X, Y);
  // Cables in front, running off the edges (the mock-up's, carried on
  // over the added rows).
  cable(g, [90, -225, 90, -150, 120, -70, 120, 0, 120, 70, 170, 60, 260, 70, 340, 80, 380, 200, 420, 210], 3, '#161616');
  cable(g, [175, 675, 175, 620, 130, 540, 150, 450, 170, 360, 210, 330, 240, 300, 300, 260, 330, 330, 420, 330], 4, '#161616');
  cable(g, [235, 675, 225, 590, 160, 500, 200, 450, 240, 400, 260, 380, 330, 390], 2, '#7a1f1f');
  cable(g, [99, 335, 70, 380, 125, 410, 110, 450, 95, 490, 60, 600, 55, 675], 2, '#161616');
  // Ordered dither to the nearest colour of the palette.
  const a = g.getImageData(0, 0, W, H).data, P = PAL.map(hex), idx = [];
  for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
    const i = (y * W + x) * 4, t = ((BAY[(y & 7) * 8 + (x & 7)] + .5) / 64 - .5) * 24;
    let best = 0, bd = 1e9;
    for (let n = 0; n < P.length; n++) { const dr = a[i] + t - P[n][0], dg = a[i + 1] + t - P[n][1], db = a[i + 2] + t - P[n][2], dd = dr * dr + dg * dg + db * db; if (dd < bd) { bd = dd; best = n; } }
    idx.push(best);
  }
  return { w: W, h: H, pal: P, idx };
}

function signature() {
  // "more To come": 30 px sans, letters 0.16 em apart, white on black.
  const px = 30, gap = .16 * px, text = 'more To come';
  const c = document.createElement('canvas'), g = c.getContext('2d');
  const font = `400 ${px}px Inter, "Segoe UI", "DejaVu Sans", sans-serif`;
  g.font = font;
  let w = 0; const at = [];
  for (const ch of text) { at.push(Math.round(w)); w += g.measureText(ch).width + gap; }
  c.width = Math.ceil(w - gap) + 2; c.height = 36;
  g.fillStyle = '#000'; g.fillRect(0, 0, c.width, c.height);
  g.font = font; g.fillStyle = '#fff'; g.textBaseline = 'alphabetic';
  [...text].forEach((ch, i) => g.fillText(ch, at[i] + 1, 28));
  const d = g.getImageData(0, 0, c.width, c.height).data, a = [];
  for (let i = 0; i < d.length; i += 4) a.push(d[i]);
  const t = text.indexOf('T');
  return { w: c.width, h: c.height, t: at[t], o: at[t + 1], e: at[t + 2] - Math.round(gap / 2), a };
}

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  const pic = await page.evaluate(draw);
  const head = Buffer.alloc(5 + 3 * pic.pal.length);
  head.writeUInt16LE(pic.w, 0); head.writeUInt16LE(pic.h, 2); head.writeUInt8(pic.pal.length, 4);
  pic.pal.forEach((c, i) => { head[5 + 3 * i] = c[0]; head[6 + 3 * i] = c[1]; head[7 + 3 * i] = c[2]; });
  const body = Buffer.alloc(pic.w * pic.h / 2);
  for (let i = 0; i < body.length; i++) body[i] = pic.idx[2 * i] << 4 | pic.idx[2 * i + 1];
  fs.writeFileSync(path.join(out, 'kumi-picture.bin'), Buffer.concat([head, body]));
  console.log(`kumi-picture.bin ${pic.w}x${pic.h}, ${pic.pal.length} colours`);
  const sig = await page.evaluate(signature);
  const sb = Buffer.alloc(10 + sig.a.length);
  [sig.w, sig.h, sig.t, sig.o, sig.e].forEach((v, i) => sb.writeUInt16LE(v, 2 * i));
  Buffer.from(sig.a).copy(sb, 10);
  fs.writeFileSync(path.join(out, 'kumi-sig.bin'), sb);
  console.log(`kumi-sig.bin ${sig.w}x${sig.h}, T at ${sig.t}, o at ${sig.o}..${sig.e}`);
  await browser.close();
})();
