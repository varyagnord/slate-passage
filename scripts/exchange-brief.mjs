import {unzipSync} from 'fflate';

const input=document.querySelector('[data-brief-file]');
if(input) setup(input);

function word(bytes){
  let found=false;
  const file=unzipSync(bytes,{filter:entry=>{
    if(entry.name!=='word/document.xml') return false;
    if(found || !entry.originalSize || entry.originalSize>2_000_000) throw Error();
    found=true;
    return true;
  }})['word/document.xml'];
  if(!file) throw Error();
  const xml=new TextDecoder('utf-8',{fatal:true}).decode(file);
  if(/<!DOCTYPE|<!ENTITY/i.test(xml)) throw Error();
  const doc=new DOMParser().parseFromString(xml,'application/xml');
  if(doc.querySelector('parsererror')) throw Error();
  const lines=[];
  for(const node of doc.getElementsByTagNameNS('*','*')){
    if(node.localName==='p') lines.push('\n');
    if(node.localName==='t' && node.childElementCount===0) lines.push(node.textContent);
    if(node.localName==='tab') lines.push('\t');
    if(node.localName==='br') lines.push('\n');
  }
  return lines.join('');
}
function setup(input){
  const form=input.form, field=form.elements.brief, pages=[];
  const status=form.querySelector('[data-brief-status]'), gallery=form.querySelector('[data-brief-gallery]');
  let busy=false;
  function show(){
    gallery.replaceChildren();
    pages.forEach(({blob,name},i)=>{
      const card=document.createElement('div'), link=document.createElement('a'), img=new Image();
      link.href=img.src=blob;
      link.target='_blank';link.rel='noopener';
      card.className='min-w-0';
      link.className='block [overflow-wrap:anywhere] text-blue-700';
      img.alt='Страница '+(i+1);
      img.className='w-full h-40 object-contain rounded-lg border border-(--border)';
      link.append(img,(i+1)+'. '+name+' ↗');card.append(link);
      function button(title,action){
        const b=document.createElement('button');
        b.type='button'; b.className='py-3 px-3 text-sm font-semibold'; b.textContent=title;
        b.setAttribute('aria-label',title+' · страница '+(i+1));
        b.onclick=()=>{if(!busy){action();show();(gallery.children[i]?.querySelector('a')||input).focus()}};
        card.append(b);
      }
      if(i)button('Выше',()=>pages.splice(i-1,0,pages.splice(i,1)[0]));
      button('Удалить',()=>URL.revokeObjectURL(pages.splice(i,1)[0].blob));
      gallery.append(card);
    });
    status.textContent='Страниц '+pages.length+' из 8. Проверьте задание перед публикацией.';
  }
  form.addEventListener('submit',e=>{if(busy){e.preventDefault();status.textContent='Дождитесь обработки файлов.'}});
  form.addEventListener('formdata',e=>{
    if(pages.length)e.formData.set('illustrations',JSON.stringify(pages.map(p=>p.data)));
  });
  async function add(name,w,h,paint){
    if(pages.length>=8)throw Error('Можно добавить только 8 страниц.');
    const scale=Math.min(1600/Math.max(w,h),3);
    if(!Number.isFinite(scale)||scale<=0||!(w>0&&h>0))throw Error();
    const c=document.createElement('canvas');
    c.width=Math.max(1,Math.floor(w*scale)); c.height=Math.max(1,Math.floor(h*scale));
    const ctx=c.getContext('2d',{alpha:false});
    ctx.fillStyle='white';ctx.fillRect(0,0,c.width,c.height);
    await paint(ctx,scale);
    const jpeg=await new Promise(resolve=>c.toBlob(resolve,'image/jpeg',.88));
    const data=(await new Promise((resolve,reject)=>{
      const r=new FileReader();r.onload=()=>resolve(r.result);r.onerror=reject;r.readAsDataURL(jpeg);
    })).split(',')[1].replaceAll('+','-').replaceAll('/','_').replace(/=+$/,'');
    if(pages.reduce((n,p)=>n+p.data.length,data.length)>4194304)throw Error('Страницы занимают больше 3 МиБ. Сократите их количество.');
    pages.push({blob:URL.createObjectURL(jpeg),data,name});
  }
  async function read(file){
    if(file.size>12_000_000)throw Error('Файл больше 12 МБ.');
    if(/\.(md|txt|docx)$/i.test(file.name)){
      const bytes=new Uint8Array(await file.arrayBuffer());
      const text=(/\.docx$/i.test(file.name)?word(bytes):new TextDecoder('utf-8',{fatal:true}).decode(bytes)).trim();
      if(!text||/[\x00-\x08\x0b\x0c\x0e-\x1f]/.test(text))throw Error();
      const value=[field.value,text].filter(Boolean).join('\n\n');
      if(value.length>field.maxLength)throw Error('В тексте больше 24 000 символов.');
      field.value=value;
    }else if(/\.pdf$/i.test(file.name)){
      const pdf=await import(input.dataset.pdf);
      pdf.GlobalWorkerOptions.workerSrc=input.dataset.worker;
      const task=pdf.getDocument({data:new Uint8Array(await file.arrayBuffer()),useWasm:false,enableXfa:false,stopAtErrors:true,maxImageSize:32_000_000});
      try{
        const doc=await task.promise;
        if(doc.numPages+pages.length>8)throw Error('Выберите PDF с меньшим числом страниц. Всего доступно 8.');
        for(let n=1;n<=doc.numPages;n++){
          const page=await doc.getPage(n), v=page.getViewport({scale:1});
          await add(file.name+' · '+n,v.width,v.height,(ctx,scale)=>page.render({canvasContext:ctx,viewport:page.getViewport({scale})}).promise);
          page.cleanup();
        }
      }finally{await task.destroy()}
    }else if(/\.(avif|webp|png|jpe?g)$/i.test(file.name)){
      const bitmap=await createImageBitmap(file);
      try{await add(file.name,bitmap.width,bitmap.height,ctx=>ctx.drawImage(bitmap,0,0,ctx.canvas.width,ctx.canvas.height))}
      finally{bitmap.close()}
    }else throw Error();
  }
  input.onchange=async()=>{
    const files=[...input.files];input.value='';
    if(!files.length)return;
    busy=input.disabled=true;
    const errors=[];
    try{
      for(const file of files.slice(0,12)){
        status.textContent='Обрабатываем '+file.name+'…';
        const start=pages.length;
        try{await read(file)}
        catch(e){
          pages.splice(start).forEach(p=>URL.revokeObjectURL(p.blob));
          errors.push(file.name+' — '+(/^[А-Я]/.test(e.message)?e.message:'не удалось прочитать файл.'));
        }
      }
      show();
      if(files.length>12)errors.push('За один раз можно выбрать до 12 файлов.');
      if(errors.length)status.textContent=errors.join(' ');
    }finally{busy=input.disabled=false}
  };
}
