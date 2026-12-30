// Reproduce a file replacement under a controlled origin with the deployed worker.
const pw = require(process.env.PW || './browser/node_modules/playwright-core');
const http = require('node:http');
const fs = require('node:fs');
const {strict:assert} = require('node:assert');
const {createHash} = require('node:crypto');
const {execFileSync} = require('node:child_process');
const frames = ['parcel','cache'].map(k=>fs.readFileSync(__dirname+'/../../crates/templates/static/editorial/'+k+'.avif'));
const sha = x=>createHash('sha256').update(x).digest('hex');
const sw = execFileSync('curl',['-fsS','https://miropencart.ru/sw.js']);
async function check(name) {
  let index = 0;
  const net = [];
  const server = http.createServer((q,r)=>{
    if (q.url==='/sw.js') {
      r.writeHead(200,{'Content-Type':'application/javascript'});
      return r.end(sw);
    }
    if (q.url.split('?')[0].endsWith('.avif')) {
      net.push([q.url,index]);
      r.writeHead(200,{'Content-Type':'image/avif','Cache-Control':(q.url.startsWith('/static/v/') || q.url.includes('?v='))?'public, max-age=31536000, immutable':'public, no-cache'});
      return r.end(frames[index]);
    }
    r.writeHead(200,{'content-type':'text/html'});
    r.end('<title>SW</title>');
  });
  const b = await pw[name].launch(name==='chromium' && process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM}:{});
  try {
    await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
    const p = await b.newPage();
    await p.goto('http://127.0.0.1:'+server.address().port+'/');
    await p.evaluate(async()=>{
      await navigator.serviceWorker.register('/sw.js');
      await navigator.serviceWorker.ready;
    });
    await p.waitForFunction(()=>navigator.serviceWorker.controller);
    const rows = [];
    for (const i of [0,1,1]) {
      index = i;
      const paths = ['/static/editorial/parcel.avif','/static/v/'+sha(frames[i]).slice(0,24)+'/editorial/parcel.avif',
        '/media/images/sample.avif','/media/images/sample-'+i+'.avif'];
      const got = await p.evaluate(paths=>Promise.all(paths.map(async path=>{
        const blob = await (await fetch(path)).blob();
        const bitmap = await createImageBitmap(blob);
        bitmap.close();
        const digest = await crypto.subtle.digest('SHA-256',await blob.arrayBuffer());
        return Array.from(new Uint8Array(digest),x=>x.toString(16).padStart(2,'0')).join('');
      })),paths);
      rows.push({revision:i,expected:sha(frames[i]),paths,got,display:got.map(x=>frames.map(sha).indexOf(x))});
      await p.waitForTimeout(300);
    }
    const limits = await p.evaluate(async () => {
      const counts = {};
      for (const [prefix, limit] of [['static',160], ['media',120]]) {
        const name = (await caches.keys()).find(k=>k.startsWith('miroc-'+prefix+'-v'));
        const key = name || 'miroc-media-v33';
        const cache = await caches.open(key);
        for (let i=0;i<limit+2;i++) await cache.put('/seed/'+i,new Response('seed'));
        const hash = 'a'.repeat(24);
        const path = prefix==='static' ? '/static/v/'+hash+'/sample.avif' : '/media/images/sample.avif?v='+hash;
        await (await fetch(path)).arrayBuffer();
        for (let n=0;n<40 && (await cache.keys()).length>limit;n++) await new Promise(resolve=>setTimeout(resolve,50));
        counts[prefix] = (await cache.keys()).length;
        if (!(await cache.match(path))) throw Error('new resource missing from '+key);
      }
      return counts;
    });
    console.log(name,rows.map(r=>r.display),limits);
    assert.deepEqual(limits,{static:160,media:120});
    if (process.env.MIRO_EVIDENCE) fs.writeFileSync(process.env.MIRO_EVIDENCE+'/'+name+'-replacement.json',JSON.stringify({rows,net,limits,sw:sha(sw)},null,2));
    for (const row of rows) assert.ok(row.got.every(hash=>hash===row.expected));
  } finally {await b.close(); server.close();}
}
(async()=>{for(const name of ['chromium','firefox']) await check(name);})().catch(err=>{console.error(err);process.exitCode=1;});
