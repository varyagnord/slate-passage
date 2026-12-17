// Offline composition on a copy. No external fonts, arbitrary URLs or HTML input.
const fs = require('node:fs'), path = require('node:path');
const {execFileSync} = require('node:child_process');
const {chromium} = require('playwright');
const root = path.join(__dirname, '../../crates/templates/static');
const [file, title, output, corner='auto'] = process.argv.slice(2);
if (!title?.trim() || title.length > 110 || !/\.avif$/i.test(output) ||
    !['auto','tl','tr','bl','br'].includes(corner) || fs.existsSync(output) ||
    fs.statSync(file).size > 4194304) throw Error('Expected input.avif "Headline" new.avif [auto|tl|tr|bl|br]');

const layout=require(root+'/js/cover-layout.js');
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
