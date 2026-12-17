import {build} from 'esbuild';
import {readFileSync,readdirSync,writeFileSync} from 'node:fs';
const dir='crates/templates/static/js/';
const result=await build({entryPoints:['scripts/writing.mjs'],bundle:true,format:'esm',target:'es2022',minify:true,metafile:true,outfile:dir+'writing.min.js',legalComments:'inline'});
const packages=new Set(Object.keys(result.metafile.inputs).filter(k=>k.startsWith('node_modules/')).map(k=>k.match(/^node_modules\/(?:@[^/]+\/)?[^/]+/)[0]));
const notices=[];
for(const pkg of [...packages].sort()){
  const info=JSON.parse(readFileSync(pkg+'/package.json'));
  const name=readdirSync(pkg).find(n=>/^licen[cs]e(\.md|\.txt)?$/i.test(n));
  if(!name) throw Error('License missing for '+pkg);
  notices.push(info.name+' '+info.version+' ('+info.license+')\n'+readFileSync(pkg+'/'+name,'utf8'));
}
writeFileSync(dir+'writing-licenses.txt',notices.join('\n\n'));
