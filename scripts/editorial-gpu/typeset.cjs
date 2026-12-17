// Offline composition on a copy. No external fonts, arbitrary URLs or HTML input.
const fs = require('node:fs'), path = require('node:path');
const {execFileSync} = require('node:child_process');
const {chromium} = require('playwright');
const root = path.join(__dirname, '../../crates/templates/static');
const [file, title, output, corner='auto'] = process.argv.slice(2);
if (!title?.trim() || title.length > 110 || !/\.avif$/i.test(output) ||
    !['auto','tl','tr','bl','br'].includes(corner) || fs.existsSync(output) ||
    fs.statSync(file).size > 4194304) throw Error('Expected input.avif "Headline" new.avif [auto|tl|tr|bl|br]');

async function layout({data, title, corner}) {
  const img = new Image();
  img.src = 'data:image/avif;base64,' + data;
  await img.decode();
  if (img.width !== 1280 || img.height !== 720) throw Error('Expected 1280×720');
  const canvas = document.createElement('canvas');
  canvas.width = 1280; canvas.height = 720;
  const c = canvas.getContext('2d',{willReadFrequently:true});
  c.drawImage(img,0,0);
  const rgba = c.getImageData(0,0,1280,720).data;
  const linear = Array.from({length:256},(_,i)=>i<=10?i/3294.6:((i/255+.055)/1.055)**2.4);
  function lum(i, opacity=0, lighten=false) {
    const channel=(j,v)=>linear[Math.round(rgba[i+j]*(1-opacity)+(lighten?255:v)*opacity)];
    return .2126*channel(0,9)+.7152*channel(1,24)+.0722*channel(2,52);
  }
  const family='Onest';
  await document.fonts.load('800 64px '+family,title+'Мир OpenCart');
  const words=title.trim().replace(/(^|\s)(в|с|и|о|на|для|из|по|не|к)\s+/giu,'$1$2\u00a0').split(/ +/);
  let best, largest;
  for(let size=84;size>=44;size-=4){
    c.font='800 '+size+'px '+family;
    const lines=[];let line='';
    for(const word of words){
      const more=line?line+' '+word:word;
      if(line && c.measureText(more).width>610){lines.push(line);line=word}
      else line=more;
    }
    lines.push(line);
    const widths=lines.map(s=>c.measureText(s).width),w=Math.ceil(Math.max(215,...widths)),h=56+lines.length*size*1.1;
    if(w>610||h>355||lines.length>4)continue;
    largest ??= {lines,size,w,h};
    for(const pos of corner==='auto'?['tl','tr','bl','br']:[corner]){
      const x=pos.endsWith('l')?80:1200-w,y=pos.startsWith('t')?72:648-h;
      let energy=0,n=0,bright=0,squared=0;
      for(let j=Math.floor(y);j<y+h;j+=5)for(let k=x;k<x+w;k+=5){
        const i=(1280*j+k)*4,l=lum(i);
        energy+=Math.abs(l-lum(i+20))+Math.abs(l-lum(i+25600));
        bright+=l;squared+=l*l;n++;
      }
      const detail=energy/n*7+Math.sqrt(Math.max(0,squared/n-(bright/n)**2));
      const score=detail+bright/n*.14+(84-size)/110+(widths.at(-1)<w*.32?.24:0);
      if(!best||score<best.score)best={x,y,w,h,lines,size,pos,score,detail};
    }
  }
  if(!best)throw Error('Use a shorter headline');
  const panel=corner==='auto' && best.detail>.18;
  if(panel){
    // Busy backgrounds: put the artwork in its own frame, keep proportions.
    c.fillStyle='#0c2046';c.fillRect(0,0,1280,720);
    Object.assign(best,largest);
    const wide=best.w>525;
    const left=wide?716:635, width=1280-left-40;
    const height=width*9/16,top=(720-height)/2;
    c.save();c.beginPath();c.roundRect(left,top,width,height,32);c.clip();
    c.drawImage(img,left,top,width,height);c.restore();
    best.x=64;best.y=(720-best.h)/2;
    rgba.set(c.getImageData(0,0,1280,720).data);
    best.pos='split';
  }
  const {x,y,w,h,lines,size,pos}=best;
  // Measure the worst background behind the entire text area, before antialiasing.
  let a=0, light=0;
  for(let j=Math.floor(y)-8;j<y+h+8;j++)for(let k=x-8;k<x+w+8;k++){
    const i=4*(1280*j+k);
    while(1.05/(lum(i,a)+.05)<4.8)a+=.02;
    while((lum(i,light,true)+.05)/.061<4.8)light+=.02;
  }
  const darkInk=light<a;
  if (darkInk) a=light;
  for(let j=0;j<720;j++)for(let k=0;k<1280;k++){
    const d=Math.hypot(Math.max(x-k,0,k-x-w)/310,Math.max(y-j,0,j-y-h)/240);
    const t=Math.max(0,Math.min(1,1.08-d)),o=a*t*t*(3-2*t);
    const i=4*(1280*j+k);
    rgba[i]=rgba[i]*(1-o)+(darkInk?255:9)*o;rgba[i+1]=rgba[i+1]*(1-o)+(darkInk?255:24)*o;rgba[i+2]=rgba[i+2]*(1-o)+(darkInk?255:52)*o;
  }
  c.putImageData(new ImageData(rgba,1280,720),0,0);
  c.fillStyle='#ffb220';c.beginPath();c.roundRect(x,y+5,38,19,10);c.fill();
  c.fillStyle=darkInk?'#091834':'#fff';c.font='700 25px '+family;c.fillText('Мир OpenCart',x+52,y+24);
  c.font='800 '+size+'px '+family;
  lines.forEach((s,i)=>c.fillText(s,x,y+50+size*(.84+i*1.1)));
  return {png:canvas.toDataURL().split(',')[1],pos,size,darkInk,opacity:a};
}

(async()=>{
  const browser=await chromium.launch({executablePath:process.env.CHROME});
  try {
    const p=await browser.newPage();
    await p.route('**/*',r=>r.abort());
    const css=fs.readFileSync(root+'/css/fonts.css','utf8').replace(/url\(\/static\/fonts\/([\w-]+\.woff2)\)/g,
      (_,name)=>'url(data:font/woff2;base64,'+fs.readFileSync(root+'/fonts/'+name,'base64')+')');
    await p.addStyleTag({content:css});
    const {png,...info}=await p.evaluate(layout,{data:fs.readFileSync(file,'base64'),title,corner});
    const tmp=fs.mkdtempSync(path.join(require('node:os').tmpdir(),'miro-cover-'));
    try {
      fs.writeFileSync(tmp+'/input.png', Buffer.from(png,'base64'));
      execFileSync('avifenc',['-q','90','-s','6','-y','444',tmp+'/input.png',tmp+'/output.avif']);
      const rendered=fs.readFileSync(tmp+'/output.avif');
      if(rendered.length<64)throw Error('AVIF encoding failed');
      fs.writeFileSync(output,rendered,{flag:'wx',mode:0o600});
    } finally { fs.rmSync(tmp,{recursive:true,force:true}) }
    console.log(info);
  } finally {await browser.close()}
})().catch(err=>{console.error(err.message);process.exitCode=1});
