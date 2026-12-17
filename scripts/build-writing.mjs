import {build} from 'esbuild';
import {readFileSync,readdirSync,writeFileSync} from 'node:fs';
const dir='crates/templates/static/js/';
const result=await build({entryPoints:['scripts/writing.mjs'],bundle:true,format:'esm',target:'es2022',minify:true,metafile:true,outfile:dir+'writing.min.js',legalComments:'inline'});
const packages=new Set(Object.keys(result.metafile.inputs).filter(k=>k.startsWith('node_modules/')).map(k=>k.match(/^node_modules\/(?:@[^/]+\/)?[^/]+/)[0]));
const notices=[];
packages.add("node_modules/emojibase-data");
notices.push(readFileSync("scripts/unicode-license.txt","utf8"));
for(const pkg of [...packages].sort()){
  const info=JSON.parse(readFileSync(pkg+'/package.json'));
  const name=readdirSync(pkg).find(n=>/^licen[cs]e(\.md|\.txt)?$/i.test(n));
  if(!name) throw Error('License missing for '+pkg);
  notices.push(info.name+' '+info.version+' ('+info.license+')\n'+readFileSync(pkg+'/'+name,'utf8'));
}
writeFileSync(dir+'writing-licenses.txt',notices.join('\n\n'));
const data=lang=>JSON.parse(readFileSync('node_modules/emojibase-data/'+lang+'/data.json'));
const en=new Map(data('en').map(x=>[x.hexcode,x]));
const symbols=data('ru').filter(x=>x.group!=null).sort((a,b)=>a.order-b.order).flatMap(x=>{
  const english=en.get(x.hexcode);
  const tags=[...(x.tags||[]),english?.label,...(english?.tags||[])].join(' ');
  return [[x.emoji,x.label,tags,x.group],...(x.skins||[]).map(s=>[s.emoji,s.label,"skin тон кожи",10])];
});
writeFileSync(dir+'symbols.min.js','export default '+JSON.stringify(symbols));
