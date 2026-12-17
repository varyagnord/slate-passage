const insert = document.querySelector('[data-insert-video]');
const textarea = document.querySelector('#product-html');
const cache = new Map();
async function lookup(raw) {
  if (!cache.has(raw)) cache.set(raw, (async () => {
    const r = await fetch(insert.dataset.lookup,{method:'POST',body:new URLSearchParams({url:raw})});
    if (!r.ok) throw new Error('Проверьте ссылку на ролик.');
    return r.json();
  })().catch(error => {cache.delete(raw); throw error;}));
  return cache.get(raw);
}
function display(node, data) {
  node.replaceChildren();
  if (data.thumbnail) {
    const img = new Image(112,63);
    img.alt = '';
    img.referrerPolicy = 'no-referrer';
    img.className = 'rounded-sm object-contain';
    img.src = data.provider === 'RUTUBE' && !data.thumbnail.includes('?') ? data.thumbnail+'?size=s' : data.thumbnail;
    img.onerror = () => img.remove();
    node.append(img);
  }
  node.append(document.createTextNode(data.title || data.provider));
}
const input = insert.querySelector('[data-inline-url]');
const status = insert.querySelector('[data-inline-preview]');
input.addEventListener('change',async () => {
  const raw=input.value.trim();
  status.replaceChildren();
  if (!raw) return;
  try {const data=await lookup(raw); if(input.value.trim()===raw) display(status,data);}
  catch(e){if(input.value.trim()===raw) status.textContent=e.message;}
});
insert.querySelector('[data-insert-at-cursor]').onclick=async () => {
  try {
    const data=await lookup(input.value.trim());
    const a=document.createElement('a');
    a.href=data.url;
    a.title='module-video';
    a.textContent=data.url;
    if(!textarea.miro?.video(data.url)) textarea.setRangeText('\n<p>'+a.outerHTML+'</p>\n',textarea.selectionStart,textarea.selectionEnd,'end');
    textarea.dispatchEvent(new Event('input',{bubbles:true}));
    input.value='';status.replaceChildren();insert.open=false;textarea.focus();
  } catch(e) {status.textContent=e.message;}
};

async function previewRow(row) {
  const link=row.querySelector('input[type=url]');
  const raw=link ? link.value.trim() : row.dataset.inlineEntry;
  let preview=row.querySelector('[data-video-summary]');
  if (!preview) {
    preview=document.createElement('div');preview.dataset.videoSummary='';
    preview.className='flex w-full items-center gap-2 text-sm';row.append(preview);
  }
  preview.replaceChildren();
  if (!raw) return;
  try {
    const data=await lookup(raw);
    if(link && link.value.trim()!==raw)return;
    row.dataset.canonical=data.url;
    display(preview,data);
    if(link && data.title) row.querySelector('input[type=text]').placeholder=data.title;
  }catch(e){if(!link || link.value.trim()===raw)preview.textContent=e.message;}
}
const initial = () => document.querySelectorAll('[data-gallery-videos] li, [data-inline-entry]').forEach(previewRow);
if(document.readyState==='complete') initial(); else window.addEventListener('DOMContentLoaded',initial,{once:true});
document.addEventListener('change',event=>{
  const row=event.target.closest('[data-gallery-videos] li');
  if(row && event.target.type==='url') previewRow(row);
});
