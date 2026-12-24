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
  store: '<path d="M3.5 7h13v10h-13z"/><path d="M7 10V6a3 3 0 0 1 6 0v4"/>',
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
  assets[`logo-${size}`] = logoSvg.replace('<svg ', `<svg width="${size}" height="${size}" `);
}

// The mockups' pictures, before the dither: 480x300, shades of grey.
const pictureCode = `
function logoMask(size){
  const c=document.createElement('canvas');c.width=c.height=size;const g=c.getContext('2d');
  g.scale(size/276,size/276);g.translate(-230,-230);g.strokeStyle=g.fillStyle='#fff';g.lineCap=g.lineJoin='round';
  g.lineWidth=22;g.beginPath();g.arc(368,357,53,0,7);g.stroke();g.clearRect(361.5,390,13,40);
  [["M298 305 L265 336 Q252 353 265 370 L298 398",20],["M438 305 L471 336 Q484 353 471 370 L438 398",20],["M352 404 V451.5 A21.5 21.5 0 0 1 309 451.5",19],["M384 404 V451.5 A21.5 21.5 0 0 0 427 451.5",19]]
    .forEach(([p,w])=>{g.lineWidth=w;g.stroke(new Path2D(p))});
  [[368,357,22],[368,265,13],[260,418,13],[476,418,13]].forEach(([x,y,r])=>{g.beginPath();g.arc(x,y,r,0,7);g.fill()});
  return c;
}
function paint(mask,fill){const c=document.createElement('canvas');c.width=mask.width;c.height=mask.height;const g=c.getContext('2d');g.drawImage(mask,0,0);g.globalCompositeOperation='source-in';g.fillStyle=fill(g,c.width);g.fillRect(0,0,c.width,c.height);return c}
function lit(stops){return (c,z)=>{const L=c.createLinearGradient(z*.15,0,z*.85,z);stops.forEach(([o,col])=>L.addColorStop(o,col));return L}}
function picture(glow,cables,logo){
  const W=480,H=300,s=document.createElement('canvas');s.width=W;s.height=H;const g=s.getContext('2d');
  g.fillStyle='#000';g.fillRect(0,0,W,H);
  const r=g.createRadialGradient(glow[0],glow[1],10,glow[0],glow[1],glow[2]);r.addColorStop(0,glow[3]);r.addColorStop(1,'#000');g.fillStyle=r;g.fillRect(0,0,W,H);
  g.lineCap='butt';
  cables.forEach(([x1,y1,x2,y2,w,c])=>{g.strokeStyle=c;g.lineWidth=w;g.beginPath();g.moveTo(x1,y1);g.lineTo(x2,y2);g.stroke()});
  const m=logoMask(logo.size);
  g.drawImage(paint(m,()=>logo.shade),logo.x+logo.drop,logo.y+logo.drop);
  g.drawImage(paint(m,lit(logo.stops)),logo.x,logo.y);
  const px=g.getImageData(0,0,W,H).data,a=[];
  for(let i=0;i<px.length;i+=4)a.push(Math.round(px[i]*.299+px[i+1]*.587+px[i+2]*.114));
  return {w:W,h:H,a};
}`;
const pictures = {
  // docs/mockups/login-simple.html
  'login-arcane': `picture([170,150,230,'#2a2a2a'],
    [[-30,250,250,-30,7,'#808080'],[-30,268,268,-30,2,'#ffffff'],[40,330,370,0,3,'#9a9a9a'],[230,330,480,80,10,'#7a7a7a'],[250,330,480,100,2,'#e0e0e0'],[330,20,480,-40,5,'#808080']],
    {size:250,x:46,y:38,drop:18,shade:'#101010',stops:[[0,'#ffffff'],[.38,'#e2e2e2'],[.62,'#808080'],[1,'#1a1a1a']]})`,
  // docs/mockups/desktop-simple.html
  'wall-arcane': `picture([380,110,200,'#1e1e1e'],
    [[170,300,480,-10,6,'#808080'],[188,300,480,8,2,'#ffffff'],[300,300,480,140,9,'#6a6a6a'],[-20,120,140,-20,3,'#8a8a8a']],
    {size:182,x:294,y:32,drop:14,shade:'#0e0e0e',stops:[[0,'#ffffff'],[.4,'#d8d8d8'],[.65,'#808080'],[1,'#1a1a1a']]})`,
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
