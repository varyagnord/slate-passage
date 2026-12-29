import {build} from 'esbuild';
import {readFileSync,readdirSync,writeFileSync} from 'node:fs';
const dir='crates/templates/static/js/';
const reactions={};
const data=lang=>JSON.parse(readFileSync('node_modules/emojibase-data/'+lang+'/data.json'));
const en=new Map(data('en').map(x=>[x.hexcode,x]));
const symbols=data('ru').filter(x=>x.group!=null).sort((a,b)=>a.order-b.order).flatMap(x=>{
  const english=en.get(x.hexcode);
  const tags=[...(x.tags||[]),english?.label,...(english?.tags||[])].join(' ');
  return [[x.emoji,x.label,tags,x.group],...(x.skins||[]).map(s=>[s.emoji,s.label,"skin тон кожи",10])];
});
const extra='→←↗↘⇒⇔↑↓•◦▪◆★☆✓✕₽$€₸₴¥£©®™§«»„“—…№×÷±≈≠≥≤';
for(const lang of 'ru en de es fr uk kk be uz az hy ka ro sr'.split(' ')){
  const read=(pkg,section)=>JSON.parse(readFileSync('node_modules/'+pkg+'/'+section+'/'+lang+'/annotations.json'))[section].annotations;
  const labels={...read('cldr-annotations-full','annotations'),...read('cldr-annotations-derived-full','annotationsDerived')};
  function title(g){
    const normalized=g.replaceAll('\ufe0f','');
    const key=({'★':'⭐','☆':'⭐','✓':'✔','✕':'❌','№':'#'})[normalized]||normalized;
    const label=labels[key]?.tts?.[0];
    if(!label)throw Error('Missing '+lang+' '+g);
    return label;
  }
  reactions[lang]=Object.fromEntries(['😊','😂','🙏','❤️','🔥','👍','✅','⚠️','💵'].map(g=>[g,title(g)]));
  const rows=symbols.map(([g,ru,tags,group])=>[g,title(g),lang==='ru'?tags:ru+' '+tags,group]);
  const signs=Object.fromEntries([...extra].map(g=>[g,title(g)]));
  const filename=lang==='ru'?'symbols.min.js':'symbols-'+lang+'.min.js';
  writeFileSync(dir+filename,'export const signs='+JSON.stringify(signs)+';export default '+JSON.stringify(rows));
}
const result=await build({define:{__REACTIONS__:JSON.stringify(reactions)},entryPoints:['scripts/writing.mjs'],bundle:true,format:'esm',target:'es2022',minify:true,metafile:true,outfile:dir+'writing.min.js',legalComments:'inline'});
const packages=new Set(Object.keys(result.metafile.inputs).filter(k=>k.startsWith('node_modules/')).map(k=>k.match(/^node_modules\/(?:@[^/]+\/)?[^/]+/)[0]));
const notices=[];
packages.add("node_modules/emojibase-data");
packages.add('node_modules/cldr-annotations-full');
packages.add('node_modules/cldr-annotations-derived-full');
notices.push(readFileSync("scripts/unicode-license.txt","utf8"));
for(const pkg of [...packages].sort()){
  const info=JSON.parse(readFileSync(pkg+'/package.json'));
  const name=readdirSync(pkg).find(n=>/^licen[cs]e(\.md|\.txt)?$/i.test(n));
  if(!name) throw Error('License missing for '+pkg);
  notices.push(info.name+' '+info.version+' ('+info.license+')\n'+readFileSync(pkg+'/'+name,'utf8'));
}
writeFileSync(dir+'writing-licenses.txt',notices.join('\n\n'));
const cardSource=readFileSync('scripts/module-cards.mjs','utf8')+readFileSync('crates/templates/static/js/thread-compose.js','utf8')+readFileSync('crates/templates/static/js/writing-editor.js','utf8')+readFileSync('scripts/media-editor.mjs','utf8')+readFileSync('scripts/writing.mjs','utf8');
const cardLabels=JSON.parse(readFileSync('scripts/writing-labels.json'));
for(const locale of Object.values(cardLabels))for(const key of Object.keys(locale))if(!cardSource.includes(key))delete locale[key];
await build({entryPoints:['scripts/module-cards.mjs'],bundle:true,minify:true,charset:'utf8',target:'es2022',define:{__CARD_LABELS__:JSON.stringify(cardLabels)},outfile:dir+'module-cards.min.js'});
