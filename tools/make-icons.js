// Draws root/arcane/system/icons/svg/*.svg (Mignon Pastel, AGPL-3.0) and
// png/*.png (Zen's own: see the README.txt there) into the files jinxed reads: *.icon, "ICON", then
// 128x128 pixels of blue, green, red (times the coverage) and coverage; and
// sections.icons, those of the settings (section-*.svg): for each size, 24
// then 48, each section as such pixels. Also the wallpaper, arcane's own,
// root/arcane/system/wallpaper.png. Run with node; needs Playwright's
// Chromium. The output is committed: the build does not run this.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');
const system = path.join(__dirname, '..', 'root', 'arcane', 'system');
const icons = path.join(system, 'icons');
const logo = fs.readFileSync(path.join(__dirname, '..', 'docs', 'logo', 'arcane-logo.svg'), 'utf8');
const rose = [...logo.matchAll(/ d="([^"]+)"/g)].map(m => m[1]).join(' ');

// In the order of SECTIONS in jinxed/src/settings.rs.
const sections = ['appearance', 'taskbar', 'display', 'sound', 'bluetooth', 'wifi', 'drivers', 'account', 'keyboard', 'date', 'power', 'services', 'about', 'network', 'privacy'];

// A castle, cherry trees and arcane's rose, in twelve colours.
function wallpaper([ROSE, W, H]) {
 const pal=[[211,198,170],[196,184,155],[229,219,196],[34,41,44],[24,28,29],[52,62,62],[86,96,90],[136,142,126],[226,168,172],[205,124,134],[247,226,218],[100,121,96]];
 const bayer=[0,8,2,10,12,4,14,6,3,11,1,9,15,7,13,5];
 const c=document.createElement('canvas');c.width=W;c.height=H;const g=c.getContext('2d');
 const [w0, h0] = [W, H]; g.scale(W / 840, H / 525); W = 840; H = 525;
 let s=7;const R=()=>(s=(s*16807)%2147483647)/2147483647;
 let gr=g.createLinearGradient(0,0,0,H);gr.addColorStop(0,'#cabd9f');gr.addColorStop(.55,'#ddd1b5');gr.addColorStop(1,'#cfc2a4');g.fillStyle=gr;g.fillRect(0,0,W,H);
 g.fillStyle='#e8dec6';g.beginPath();g.arc(618,190,150,0,7);g.fill();
 // far hills
 g.fillStyle='#a3a48f';g.beginPath();g.moveTo(0,400);for(let x=0;x<=W;x+=10)g.lineTo(x,378+24*Math.sin(x/90)+10*Math.sin(x/31));g.lineTo(W,H);g.lineTo(0,H);g.fill();
 // castle
 const cx=330;const tier=(y,w,h,rw)=>{g.fillStyle='#8d9482';g.fillRect(cx-w/2,y,w,h);g.fillStyle='#22292c';g.fillRect(cx-w/2,y+h*.62,w,h*.4);
  for(let x=cx-w/2+7;x<cx+w/2-6;x+=13){g.fillRect(x,y+h*.2,5,h*.32)}
  g.beginPath();g.moveTo(cx-rw/2-12,y+2);g.quadraticCurveTo(cx-rw/2+16,y-4,cx-w*.36,y-24);g.lineTo(cx+w*.36,y-24);g.quadraticCurveTo(cx+rw/2-16,y-4,cx+rw/2+12,y+2);g.lineTo(cx+rw/2+8,y+8);g.lineTo(cx-rw/2-8,y+8);g.fill();
  g.strokeStyle='#56605a';g.lineWidth=1;for(let k=-1;k<=1;k+=.1){g.beginPath();g.moveTo(cx+k*w*.36,y-23);g.lineTo(cx+k*rw/2,y+2);g.stroke()}
  g.fillStyle='#22292c';g.beginPath();g.moveTo(cx-w*.2,y-6);g.quadraticCurveTo(cx-w*.05,y-14,cx,y-36);g.quadraticCurveTo(cx+w*.05,y-14,cx+w*.2,y-6);g.fill();
  g.fillStyle='#c4b89b';g.beginPath();g.moveTo(cx-w*.09,y-9);g.lineTo(cx,y-25);g.lineTo(cx+w*.09,y-9);g.fill();g.fillStyle='#22292c';g.fillRect(cx-1,y-22,2,13)};
 tier(360,230,60,270);tier(304,180,48,222);tier(252,136,44,176);tier(204,98,40,134);
 g.fillRect(cx-37,176,74,5);g.fillRect(cx-37,168,5,9);g.fillRect(cx+32,168,5,9);
 // stones, trees
 g.fillStyle='#56605a';g.beginPath();g.moveTo(cx-125,410);g.lineTo(cx+125,410);g.lineTo(cx+165,H);g.lineTo(cx-165,H);g.fill();
 g.strokeStyle='#343e3e';for(let y=418;y<H;y+=11)for(let x=cx-160+R()*9;x<cx+160;x+=14+R()*8)g.strokeRect(x,y,12+R()*6,9);
 for(let k=0;k<900;k++){const x=R()*W,e=Math.abs(x-cx)/W,y=452-60*e+R()*110+14*Math.sin(x/28);g.fillStyle=['#181c1d','#22292c','#343e3e'][R()*3|0];g.beginPath();g.arc(x,y,5+R()*13,0,7);g.fill()}
 // the rose of arcane, in place of a character
 g.save();g.translate(478,18);g.scale(.88,.88);g.translate(-120,-120);const p=new Path2D(ROSE);
 g.fillStyle='#e2a8ac';g.save();g.scale(1,1);g.beginPath();g.moveTo(205,215);g.lineTo(300,165);g.lineTo(420,185);g.lineTo(445,270);g.lineTo(400,345);g.lineTo(290,350);g.lineTo(210,300);g.fill();g.restore();
 g.fillStyle='#1c2224';g.fill(p,'evenodd');g.restore();
 // branches
 const bl=[];const br=(x,y,a,l,w)=>{if(l<7)return;const n=x+Math.cos(a)*l,m=y+Math.sin(a)*l;g.strokeStyle='#22292c';g.lineWidth=w;g.beginPath();g.moveTo(x,y);g.lineTo(n,m);g.stroke();if(w<3.2)for(let k=0;k<2;k++)bl.push([n+R()*18-9,m+R()*18-9]);br(n,m,a+R()*.7-.4,l*.82,w*.74);if(R()<.85)br(n,m,a-.5-R()*.5,l*.66,w*.55);if(R()<.7)br(n,m,a+.5+R()*.5,l*.62,w*.5)};
 br(842,6,3.1,34,6);br(520,-6,2.7,48,5);br(-4,330,-.5,46,6);br(-4,395,-.15,40,5);br(-4,30,.5,40,5);
 for(const[x,y]of bl){for(let k=0;k<5;k++){const a=k*1.257+x;g.fillStyle=R()<.55?'#e7b0b3':R()<.6?'#f7e2da':'#cd7c86';g.beginPath();g.arc(x+Math.cos(a)*2.6,y+Math.sin(a)*2.6,2.1,0,7);g.fill()}g.fillStyle='#7c3f49';g.fillRect(x,y,1,1)}
 for(let k=0;k<70;k++){g.fillStyle='#e2a8ac';g.fillRect(R()*W,R()*430,2,1)}
 W = w0; H = h0;
 const d=g.getImageData(0,0,W,H),q=d.data;for(let y=0;y<H;y++)for(let x=0;x<W;x++){const o=(y*W+x)*4,t=(bayer[(y&3)*4+(x&3)]/16-.47)*17;let b=1e9,B;for(const p of pal){const e=(q[o]+t-p[0])**2+(q[o+1]+t-p[1])**2+(q[o+2]+t-p[2])**2;if(e<b){b=e;B=p}}q[o]=B[0];q[o+1]=B[1];q[o+2]=B[2]}
 g.putImageData(d, 0, 0);
 const big = document.createElement('canvas'); big.width = 2 * W; big.height = 2 * H;
 const b2 = big.getContext('2d'); b2.imageSmoothingEnabled = false; b2.drawImage(c, 0, 0, 2 * W, 2 * H);
 return big.toDataURL('image/png');
}

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  const pixels = async (name, size, kind = 'svg') => {
    const px = await page.evaluate(async ([src, size]) => {
      const i = new Image(); i.src = src; await i.decode();
      const c = document.createElement('canvas'); c.width = c.height = size;
      const g = c.getContext('2d'); g.drawImage(i, 0, 0, size, size);
      return [...g.getImageData(0, 0, size, size).data];
    }, ['data:image/' + (kind === 'svg' ? 'svg+xml' : kind) + ';base64,' + fs.readFileSync(path.join(icons, kind, name + '.' + kind)).toString('base64'), size]);
    const out = Buffer.alloc(px.length);
    for (let k = 0; k < px.length; k += 4) {
      const a = px[k + 3], m = v => Math.round(v * a / 255);
      out.set([m(px[k + 2]), m(px[k + 1]), m(px[k]), a], k);
    }
    return out;
  };
  for (const f of fs.readdirSync(path.join(icons, 'svg')).filter(f => !f.startsWith('section-')).map(f => f.replace('.svg', ''))) {
    fs.writeFileSync(path.join(icons, f + '.icon'), Buffer.concat([Buffer.from('ICON'), await pixels(f, 128)]));
  }
  fs.writeFileSync(path.join(icons, 'zen.icon'), Buffer.concat([Buffer.from('ICON'), await pixels('zen', 128, 'png')]));
  const small = [];
  for (const size of [24, 48]) for (const s of sections) small.push(await pixels('section-' + s, size));
  fs.writeFileSync(path.join(icons, 'sections.icons'), Buffer.concat(small));
  const url = await page.evaluate(wallpaper, [rose, 960, 600]);
  fs.writeFileSync(path.join(system, 'wallpaper.png'), Buffer.from(url.split(',')[1], 'base64'));
  await browser.close();
})();
