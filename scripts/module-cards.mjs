const lang=document.documentElement.lang.split('-')[0],labels=__CARD_LABELS__[lang]||{};
const tr=k=>labels[k]||k;
const prefix=lang==='ru'?'':'/'+lang;
const home=location.hostname==='docs.miropencart.ru'?'https://miropencart.ru':location.origin;
const path=r=>home+prefix+'/module/'+r.slug;
function el(tag,cls='',text=''){
 const e=document.createElement(tag);e.className=cls;e.textContent=text;return e
}
const uuid=/^[a-f\d]{8}-(?:[a-f\d]{4}-){3}[a-f\d]{12}$/i;
function local(raw){
 try{
   const url=new URL(raw);
   if(!url.username&&!url.password&&[home,'https://miropencart.ru'].includes(url.origin))return url
 }catch{}
}
function marker(href){
 const u=local(href),id=u?.pathname.match(/^\/module-ref\/([^/]+)$/)?.[1];
 if(uuid.test(id)&&['#card','#chip'].includes(u.hash))return {id,format:u.hash.slice(1)}
}
const slug=href=>local(href)?.pathname.match(/^\/(?:[a-z]{2}\/)?module\/([a-z0-9_-]+)\/?$/i)?.[1];
async function fetchRows(args,signal){
 const res=await fetch('/api/v1/catalog/cards?'+new URLSearchParams(args),{signal,credentials:'omit',referrerPolicy:'no-referrer',headers:{'Accept-Language':lang}});
 if(!res.ok)throw Error();
 return (await res.json()).filter(r=>uuid.test(r.id)&&/^[a-z0-9_-]+$/i.test(r.slug)&&r.title)
}
const money=new Intl.NumberFormat(lang,{maximumFractionDigits:2});
const price=v=>v?money.format(v/100)+' ₽':tr('Бесплатно');
function cover(r){
 if(!/^\/(?:media\/images|static\/(?:v\/[a-f0-9]+\/)?products)\/[\w.-]+$/.test(r.cover))return el('span','mc-cover mc-letter',r.title[0]);
 const img=el('img','mc-cover');img.loading='lazy';img.alt='';img.src=home+r.cover;
 img.onerror=()=>img.replaceWith(el('span','mc-cover mc-letter',r.title[0]));
 return img
}
function details(r,rich=true){
 const info=el('span','mc-copy'),title=el('strong','',r.title);
 if(r.version)title.append(el('small','',' v'+r.version));
 info.append(title);
 if(rich&&r.summary)info.append(el('span','mc-summary',r.summary));
 const meta=el('span','mc-meta');
 if(r.reviews)meta.append(el('span','mc-star','★ '+money.format(r.rating)+' ('+r.reviews+')'));
 if(r.author){
  const name=el('span','',r.author);
  if(r.verified){const badge=el('b','mc-check',' ✓');badge.title=tr('Проверенный продавец');name.append(badge)}
  meta.append(name)
 }
 const badges=el('span','mc-meta');
 const versions=[...new Set((r.compatibility||[]).map(s=>s.replace(/^oc(store)?(\d)(\d)$/,(_,store,x,y)=>(store?'ocStore ':'OC ')+(x==='2'?x+'.'+y:x+'.x'))))];
 for(const v of versions.slice(0,3))badges.append(el('small','',v));
 if(versions.length>3){const more=el('small','','+'+(versions.length-3));more.title=versions.slice(3).join(', ');badges.append(more)}
 if(rich&&r.category)badges.append(el('small','',r.category));
 info.append(meta,badges);
 return info
}
function cost(r){
 const value=el('span','mc-price'+(!r.price?' mc-free':''),price(r.price));
 if(r.old>r.price&&r.price){value.append(el('s','',price(r.old)),el('small','','−'+Math.round(100*(1-r.price/r.old))+'%'))}
 return value
}
function display(r,format='card',edit=false){
 const box=el('span','mc-box mc-'+format);
 const link=el(edit?'span':'a','mc-link');
 if(!edit){link.href=path(r);link.target='_blank';link.rel='noopener noreferrer'}
 if(format==='chip'){
   link.append(cover(r),el('strong','',r.title),cost(r));
   const hover=el('span','mc-preview');hover.append(cover(r),details(r));link.append(hover)
 }else{
   const side=el('span','mc-side');side.append(cost(r));
   if(!edit)side.append(el('span','mc-go',tr('Подробнее')+' ↗'));
   link.append(cover(r),details(r),side)
 }
 box.append(link);
 if(!edit&&format==='card'&&home===location.origin){
   const tools=el('span','fav-actions'),fav=el('button','fav-heart'),share=el('button','',tr('Поделиться')+' ↗');
   fav.type=share.type='button';fav.dataset.fav=r.slug;fav.setAttribute('aria-label',tr('В избранное')+' · '+r.title);
   share.dataset.share=path(r);share.dataset.title=r.title;
   tools.append(fav,share);box.append(tools);
   queueMicrotask(()=>document.dispatchEvent(new Event('miro:cards')));
 }
 if(!edit&&format==='card'&&/^https:\/\//.test(r.demo)){
   const demo=el('a','mc-demo',tr('Демо')+' ↗');demo.href=r.demo;demo.target='_blank';demo.rel='noopener noreferrer nofollow';box.append(demo)
 }
 return box
}
const waiting=new Map();
let timer;
function load(id,callback){
 if(!uuid.test(id))return;
 if(!waiting.has(id))waiting.set(id,[]);
 waiting.get(id).push(callback);
 if(!timer)timer=setTimeout(flush,16)
}
async function flush(){
 const batch=new Map([...waiting].slice(0,24));
 for(const k of batch.keys())waiting.delete(k);
 timer=waiting.size?setTimeout(flush,40):0;
 try{
  for(const row of await fetchRows({ids:[...batch.keys()].sort().join(',')}))
    for(const fn of batch.get(row.id)||[])fn(row)
 }catch{/* The permanent link works without a preview. */}
}
const seen=new WeakSet(),selector='a[href*="/module-ref/"]';
function hydrate(a){
 if(seen.has(a)||a.closest('.mw,[contenteditable],pre,code'))return;
 const m=marker(a.href);
 if(!m)return;
 seen.add(a);
 load(m.id,r=>{
   if(!a.isConnected||marker(a.href)?.id!==r.id)return;
   const box=display(r,m.format);a.replaceWith(box);
   if(m.format==='card')group(box)
 })
}
function group(box){
 const p=box.parentElement;
 if(!p)return;
 if(p.matches('p')&&[...p.childNodes].every(n=>n.matches?.('.mc-card,br')||!n.textContent.trim())){
   p.classList.add('mc-group');
   let first=p;
   if(p.previousElementSibling?.matches('p.mc-group')){first=p.previousElementSibling;first.append(...p.children);p.remove()}
   const next=first.nextElementSibling;
   if(next?.matches('p.mc-group')){first.append(...next.children);next.remove()}
 }
}
function scan(root){
 if(root.nodeType!==1||root.closest('.mw'))return;
 if(root.matches(selector))hydrate(root);
 else root.querySelectorAll(selector).forEach(hydrate)
}
window.miroCards={marker,home,slug,load,display,fetchRows,el,cover,details,cost,path,tr};
scan(document.body);
new MutationObserver(records=>{
 for(const record of records)for(const n of record.addedNodes)scan(n)
}).observe(document.body,{subtree:true,childList:true});
