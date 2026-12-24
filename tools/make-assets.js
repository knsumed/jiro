// Renders the icons and the logo of docs/mockups/desktop.html into 8-bit
// alpha masks for jinxed: jinxed/assets/<name>.a8 = width u16 LE, height u16 LE,
// then width*height bytes (0 = clear, 255 = solid). White on black, so the
// coverage is the red channel. Run with node; needs Playwright's Chromium.
// The output is committed: the build does not run this.
// Also the grey pictures jinxed dithers in two colours (the login's and the
// default wallpaper, drawn by the canvas code of docs/mockups/login-simple
// and desktop-simple): jinxed/assets/<name>.grey = width u16 LE, height u16
// LE, then a zlib stream of width*height bytes (0 = black, 255 = white).
// `node tools/make-assets.js login-arcane` makes only the ones named.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const zlib = require('zlib');

const out = path.join(__dirname, '..', 'jinxed', 'assets');
const logoSvg = fs.readFileSync(path.join(__dirname, '..', 'docs', 'logo', 'arcane-logo.svg'), 'utf8');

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
  assets[`logo-${size}`] = logoSvg.replace('#000000', '#ffffff').replace('<svg ', `<svg width="${size}" height="${size}" `);
}

// The mockups' pictures, before the dither: 480x300, shades of grey.
const jinx = Buffer.from(fs.readFileSync(path.join(__dirname, '..', 'docs', 'logo', 'jinx-wallpaper.svg'), 'utf8')
  .replace(/<rect width="1920".*?\/>/, '')
  .replace(/#\w{6}/g, (c) => ({ '#48b4dc': '#484848', '#3a9fcb': '#343434', '#2f8fbb': '#141414', '#2f86b0': '#404040', '#26739b': '#181818',
    '#f8e4da': '#ffffff', '#f3d9cf': '#f0f0f0', '#dcb8b2': '#b0b0b0', '#7d3558': '#808080', '#4fb3d6': '#808080', '#e0a83c': '#ffffff' })[c] || '#000000')).toString('base64');
const pictureCode = `
const ROSE = 'M170 421 184 464 188 472 240 476 240 470 224 440 218 433 174 419Z M476 402 438 346 429 337 418 384 382 446 384 434 399 380 398 379 334 409 240 428 240 432 275 484 370 490 374 492 476 406Z M369 296 361 300 340 321 340 324 368 317Z M226 296 218 312 192 338 222 336 243 326 242 320Z M277 284 310 304 326 307 367 273 330 280 305 282 299 280 296 269 291 263 278 276Z M342 262 340 259 322 250 311 252 304 257 306 273 330 272 340 267Z M361 235 362 240 372 248 378 257 382 267 384 305 400 286 396 262 380 240Z M326 244 344 246 352 258 364 256 350 238 342 235 336 235Z M331 230 328 228 314 227 304 230 298 235 298 248 302 249 315 237Z M402 213 345 214 299 212 263 224 260 227 274 264 286 248 292 226 306 219 354 220 376 228 394 240 408 268 412 282 412 306 350 336 286 355 260 358 204 359 202 366 217 408 290 403 378 379 400 354 398 352 366 354 353 352 410 323 440 294 421 237Z M192 208 149 220 146 223 132 268 129 308 144 390 194 408 196 405 185 375 165 344 199 302 205 288 207 275 186 247 161 234 190 235 194 220Z M319 190 314 190 303 202 322 204 323 199Z M328 172 227 176 224 179 209 230 210 250 267 343 308 334 315 330 265 292 248 231 226 202 256 217 320 176 332 184 331 174Z M288 150 283 159 285 162 342 162 344 165 346 200 398 200 414 204 455 287 448 304 440 312 440 316 470 343 478 340 512 314 510 294 486 240 446 183 442 180 423 179 405 190 415 172 414 158 358 149Z';
function logoMask(size){
  const c=document.createElement('canvas');c.width=c.height=size;const g=c.getContext('2d');
  g.scale(size/400,size/400);g.translate(-120,-120);g.fillStyle='#fff';g.fill(new Path2D(ROSE),'evenodd');
  return c;
}
function paint(mask,fill){const c=document.createElement('canvas');c.width=mask.width;c.height=mask.height;const g=c.getContext('2d');g.drawImage(mask,0,0);g.globalCompositeOperation='source-in';g.fillStyle=fill(g,c.width);g.fillRect(0,0,c.width,c.height);return c}
async function picture(glow,cables,logo,figure){
  const W=480,H=300,s=document.createElement('canvas');s.width=W;s.height=H;const g=s.getContext('2d');
  g.fillStyle='#000';g.fillRect(0,0,W,H);
  const r=g.createRadialGradient(glow[0],glow[1],10,glow[0],glow[1],glow[2]);r.addColorStop(0,glow[3]);r.addColorStop(1,'#000');g.fillStyle=r;g.fillRect(0,0,W,H);
  g.lineCap='butt';
  cables.forEach(([x1,y1,x2,y2,w,c])=>{g.strokeStyle=c;g.lineWidth=w;g.beginPath();g.moveTo(x1,y1);g.lineTo(x2,y2);g.stroke()});
  // The rose is black, on a disc in the accent.
  const z=logo.size;const L=g.createLinearGradient(logo.x,logo.y,logo.x+z,logo.y+z);L.addColorStop(0,'#ffffff');L.addColorStop(.45,'#909090');L.addColorStop(1,'#707070');g.fillStyle=L;g.beginPath();g.arc(logo.x+z/2,logo.y+z/2,z/2,0,7);g.fill();
  if(figure){
    const i=new Image();i.src=figure;await i.decode();
    g.drawImage(i,-62,-8,560,315);
  }else{const k=z*.86;g.drawImage(paint(logoMask(k),()=>'#000'),logo.x+(z-k)/2,logo.y+(z-k)/2);}
  const px=g.getImageData(0,0,W,H).data,a=[];
  for(let i=0;i<px.length;i+=4)a.push(Math.round(px[i]*.299+px[i+1]*.587+px[i+2]*.114));
  return {w:W,h:H,a};
}`;
const pictures = {
  // docs/mockups/login-simple.html
  'login-arcane': `picture([170,150,230,'#2a2a2a'],
    [[-30,250,250,-30,7,'#808080'],[-30,268,268,-30,2,'#ffffff'],[40,330,370,0,3,'#9a9a9a'],[230,330,480,80,10,'#7a7a7a'],[250,330,480,100,2,'#e0e0e0'],[330,20,480,-40,5,'#808080']],
    {size:250,x:46,y:38})`,
  // Jinx (docs/logo/jinx-wallpaper.svg without its ground) before a lit
  // disc, with the cables of docs/mockups/desktop-simple.html.
  'wall-arcane': `picture([360,120,220,'#262626'],
    [[150,300,460,-10,6,'#808080'],[168,300,480,-12,2,'#ffffff'],[300,300,480,140,9,'#6a6a6a'],[-20,120,140,-20,3,'#8a8a8a']],
    {size:230,x:228,y:22},'data:image/svg+xml;base64,${jinx}')`,
};

const only = process.argv.slice(2);
const wanted = (name) => only.length === 0 || only.includes(name);

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  for (const [name, call] of Object.entries(pictures)) {
    if (!wanted(name)) continue;
    const data = await page.evaluate((code) => eval(code), `${pictureCode}; ${call}`);
    const head = Buffer.alloc(4);
    head.writeUInt16LE(data.w, 0);
    head.writeUInt16LE(data.h, 2);
    const z = zlib.deflateSync(Buffer.from(data.a), { level: 9 });
    fs.writeFileSync(path.join(out, `${name}.grey`), Buffer.concat([head, z]));
    console.log(`${name}.grey ${data.w}x${data.h}, ${z.length} bytes`);
  }
  for (const [name, markup] of Object.entries(assets)) {
    if (!wanted(name)) continue;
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
