(() => {
  const form=document.querySelector('form[data-writing-editor]');
  if (!form) return;
  if (location.hash==='#rules' && document.querySelector('#rules')) document.querySelector('#rules').open=true;
  const $=id=>document.getElementById(id);
  const text=$('post-text'), cover=$('cover'), img=$('blog-cover'), status=$('cover-info');
  const canvas=$('flow-preview'), steps=$('flow-steps'), note=$('flow-note'), insert=$('flow-add');
  $('art-panel').hidden=false;
  function brief(){
    const scene=$('art-scene').value.trim()||$('post-excerpt').value.trim()||'Уточните действие главного героя';
    const story=$('post-title').value+' '+scene;
    const developer=/код|php|разработ|ocmod|отлад|шаблон/i.test(story);
    const example=/чек|фискал|54-фз|эдо/i.test(story)?14:/вход|авторизац|oauth/i.test(story)?16:/документац|инструкц/i.test(story)?17:15;
    $('art-brief').value=[
      'Мир OpenCart · обложка 1440 × 810. Тема — '+$('post-title').value.trim(),
      'Один главный сюжет — '+scene,
      'Эталон стиля — 02-approved-articles-cobalt-amber.jpg. Сохранить характер линий и палитру. Создать самостоятельную композицию.',
      'Тёплая редакционная векторная иллюстрация. Светлый фон, тёмный контур, кобальтовый синий и янтарный, зелёный для результата. Один герой или предмет, одна ясная деталь. Оставить поля 10%.',
      'Визуальные ориентиры из брендбука — персонаж '+(developer?'09, разработчик':'10, владелец магазина')+', пример композиции '+example+'. Не копировать посторонние детали примера.',
      'Без надписей, цифр, логотипов, выдуманных экранов и персональных данных. Проверить читаемость в миниатюре.'
    ].join('\n');
  }
  ['art-scene','post-title','post-excerpt'].forEach(id=>$(id).addEventListener('input',brief));
  $('art-panel').addEventListener('toggle',brief);
  brief();
  let pending=false;
  function draw(){
    const rows=steps.value.split('\n').map(s=>s.trim()).filter(Boolean);
    const valid=rows.length>=2 && rows.length<=5 && rows.every(s=>Array.from(s).length<=40);
    canvas.hidden=!valid;
    insert.disabled=!valid || pending;
    note.textContent=valid?'Проверьте последовательность и подписи.':'Нужно от двух до пяти строк, до 40 знаков в каждой.';
    if (!valid) return;
    canvas.width=1440; canvas.height=rows.length*196+64;
    const ctx=canvas.getContext('2d');
    ctx.fillStyle='#fffbf2';ctx.fillRect(0,0,1440,canvas.height);
    rows.forEach((s,i)=>{
      const y=130+i*196;
      ctx.fillStyle=i===rows.length-1?'#dcfce7':'#e0ebff';
      ctx.lineWidth=5;ctx.strokeStyle='#17233d';
      ctx.beginPath();ctx.roundRect(44,y-72,1352,144,36);ctx.fill();ctx.stroke();
      ctx.fillStyle='#ffba36';ctx.beginPath();ctx.arc(136,y,46,0,2*Math.PI);ctx.fill();ctx.stroke();
      ctx.fillStyle='#17233d';ctx.font='bold 54px sans-serif';ctx.textBaseline='middle';
      ctx.textAlign='center';ctx.fillText(String(i+1),136,y+2);
      ctx.textAlign='left';ctx.font='bold 50px sans-serif';ctx.fillText(s,220,y+2,1120);
      if(i) {ctx.beginPath();ctx.moveTo(701,y-108);ctx.lineTo(720,y-88);ctx.lineTo(739,y-108);ctx.stroke();}
    });
    return rows.join(' → ');
  }
  steps.addEventListener('input',draw);
  $('flow-auto').onclick=()=>{
    steps.value=Array.from(text.value.matchAll(/^##\s+(.+)$/gm),m=>m[1]).slice(0,5).join('\n');
    draw();
  };
  insert.onclick=async()=>{
    if(pending)return;
    const label=draw();
    if(!label)return;
    const at=text.selectionEnd;
    const original=text.value;
    if (original.length+label.length+150>text.maxLength){note.textContent='Сократите текст перед вставкой.';return}
    note.textContent='Сохраняем схему и проверяем качество…';pending=true;insert.disabled=true;steps.disabled=true;$('flow-auto').disabled=true;
    try{
      const data=await new Promise(resolve=>canvas.toBlob(resolve));
      if(!data)throw Error();
      const res=await fetch('/admin/media/upload?diagram=true',{method:'POST',headers:{'Content-Type':'application/octet-stream'},body:data});
      const media=await res.json();
      if(!res.ok || !/^\/media\/images\/[0-9a-f-]{36}\.avif$/.test(media.url))throw Error();
      const markup='\n\n!['+label.replace(/([\\\[\]])/g,'\\$1')+']('+media.url+')\n\n';
      if(text.value!==original){note.textContent='Текст изменился. Вставьте вручную '+markup;return;}
      text.setRangeText(markup,at,at,'end');
      text.dispatchEvent(new Event('input',{bubbles:true}));
      note.textContent='Схема вставлена в статью. Проверьте предпросмотр.';
    }catch{note.textContent='Не удалось сохранить схему. Проверьте сеанс и соединение.';}
    finally{pending=false;steps.disabled=false;$('flow-auto').disabled=false;insert.disabled=false;}
  };
  function showCover(){
    const path=cover.value.trim();
    img.hidden=true;
    if (!/^\/(media\/images\/[a-f0-9-]{36}|static\/editorial\/(notify|speed|cache|modules|parcel|find|gallery|pay|link|prices))\.avif$/.test(path)){
      img.removeAttribute('src');
      status.textContent=path?'Проверьте путь к AVIF в медиатеке.':'Для Дзена добавьте обложку AVIF шириной от 700 px.';
      return;
    }
    img.src=path;
  }
  img.onload=()=>{
    img.hidden=false;
    status.textContent=img.naturalWidth+' × '+img.naturalHeight+' px · AVIF · '+(img.naturalWidth<700?'Узкая обложка для Дзена':'Ширина подходит. Импорт проверьте в Студии.');
  };
  img.onerror=()=>{img.hidden=true;status.textContent='Не удалось загрузить обложку.'};
  cover.addEventListener('change',showCover);
  showCover();
  $('use-cover').hidden=false;
  $('use-cover').onclick=()=>{
    const url=document.querySelector('[data-media-url]')?.value;
    if (!url){status.textContent='Сначала загрузите изображение.';return}
    cover.value=url;
    cover.dispatchEvent(new Event('input',{bubbles:true}));
    showCover();
  };
  $('md-tools').hidden=false;
  $('md-tools').addEventListener('click',event=>{
    const mark=event.target.dataset.wrap;
    if (!mark) return;
    const a=text.selectionStart,b=text.selectionEnd;
    const picked=text.value.slice(a,b);
    const suffix=mark.endsWith(' ')?'':mark;
    text.setRangeText(mark+picked+suffix,a,b,'end');
    text.focus();
    text.setSelectionRange(a+mark.length,b+mark.length);
    text.dispatchEvent(new Event('input',{bubbles:true}));
  });
  function metrics(){
    const n=Array.from(text.value.trim()).length;
    $('article-metrics').textContent=n+' знаков · '+Math.ceil(n/1200)+' мин чтения · заголовков '+(text.value.match(/^#{2,4}\s/gm)||[]).length+(text.value.includes('Требует проверки')?' · Остались пометки ИИ':'');
  }
  metrics();
  let active;
  form.addEventListener('input',()=>{
    active?.abort();
    $('channel-view').hidden=true;
    metrics();
  });
  $('channel-preview').hidden=false;
  $('channel-preview').onclick=async()=>{
    active?.abort();
    const ctrl=active=new AbortController();
    $('channel-view').hidden=false;
    $('channel-status').textContent='Проверяем…';
    $('dzen-sample').replaceChildren();
    $('vk-sample').value=$('max-sample').value='';
    try{
      const data={text:text.value,cover:cover.value.trim(),title:$('post-title').value,excerpt:$('post-excerpt').value,slug:$('post-slug')?.value||form.dataset.slug,channels:true};
      const response=await fetch(form.dataset.preview,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(data),signal:ctrl.signal,cache:'no-store'});
      if(!response.ok) throw Error();
      const sample=await response.json();
      if(ctrl.signal.aborted) return;
      $('channel-status').textContent=sample.notice;
      $('dzen-sample').innerHTML=sample.dzen;
      $('vk-sample').value=sample.vk;
      $('max-sample').value=sample.max;
    } catch {
      if(!ctrl.signal.aborted) $('channel-status').textContent='Проверка недоступна. Сохраните текст и проверьте вход.';
    }
  };
})();

(() => {
  const button=document.getElementById('generate-art');
  if(!button)return;
  const form=button.form, url='/admin/blog/art/'+form.dataset.blogDraft;
  const state=document.getElementById('art-state'), image=document.getElementById('art-result');
  const apply=document.getElementById('apply-art'), cover=form.elements.cover;
  let timer, pending=false, saving=false;
  async function check(){
    clearTimeout(timer);
    if(pending||saving)return;
    pending=true;
    try{
      const res=await fetch(url,{cache:'no-store'});
      if(!res.ok)throw Error();
      const {job,phase,online}=await res.json();
      const busy=phase==='queued'||phase==='running';
      button.disabled=busy;
      button.textContent=busy?'Готовим обложку…':phase==='ready'?'Создать другой вариант':'Создать обложку';
      state.textContent=({
        empty:'Сюжет возьмём из поля выше или из заголовка. Вариант появится здесь и будет доступен 14 дней.',
        queued:'Задание в очереди. Можно закрыть страницу и вернуться позже.',
        running:'Готовим иллюстрацию. Текст можно продолжать редактировать.',
        failed:'Три попытки не удались. Проверьте Red и повторите.',
        ready:'Обложка готова. Выберите её и сохраните черновик. Новый вариант заменит этот предпросмотр.'
      })[phase];
      if(!online && (busy||phase==='empty'))state.textContent+=' Red пока не на связи.';
      image.hidden=apply.hidden=document.getElementById('edit-art').hidden=phase!=='ready';
      if(phase==='ready')image.src='/admin/blog/illustrations/'+job;
      if(busy)timer=setTimeout(check,12000);
    }catch{
      state.textContent='Не удалось проверить очередь. Повторим через минуту.';
      timer=setTimeout(check,60000);
    }finally{pending=false}
  }
  document.getElementById('edit-run').onclick=()=>submitArt(true);
  button.onclick=()=>submitArt(false);
  async function submitArt(edit){
    if(saving||pending)return;
    const prompt=edit?document.getElementById('edit-instruction').value.trim():[document.getElementById('post-title').value,document.getElementById('art-scene').value].map(x=>x.trim()).filter(Boolean).join('. ').replace(/\s+/g,' ').slice(0,900);
    if(prompt.length<8){state.textContent='Опишите сюжет подробнее, хотя бы в 8 символах.';return}
    saving=button.disabled=apply.disabled=true;
    try{
      const res=await fetch(url,{method:'POST',body:new URLSearchParams(edit?{
        prompt,source:image.src.split('/').pop(),quality:document.getElementById('edit-quality').value
      }:{prompt})});
      if(!res.ok && res.status!==409)throw Error();
      await res.json().catch(()=>null);
    }catch{state.textContent='Не удалось отправить задание. Проверьте вход в кабинет.';button.disabled=false;return}
    finally{saving=apply.disabled=false}
    check();
  };
  apply.onclick=async()=>{
    if(saving||pending)return;
    saving=button.disabled=apply.disabled=true;
    const before=cover.value;
    state.textContent='Сохраняем в медиатеку…';
    try{
      const source=await fetch(image.src);
      if(!source.ok||source.headers.get('content-type')!=='image/avif')throw Error();
      const res=await fetch('/admin/media/upload',{method:'POST',headers:{'Content-Type':'application/octet-stream'},body:await source.blob()});
      const media=await res.json();
      if(!res.ok||!/^\/media\/images\/[0-9a-f-]{36}\.avif$/.test(media.url))throw Error();
      if(before!==cover.value){state.textContent='Вы уже поменяли обложку. Вариант сохранён в медиатеку.';return}
      cover.value=media.url;cover.dispatchEvent(new Event('input',{bubbles:true}));cover.dispatchEvent(new Event('change'));
      state.textContent='Выбрано. Сохраните черновик, чтобы закрепить обложку.';
    }catch{state.textContent='Не удалось сохранить обложку. Повторите попытку.'}
    finally{saving=button.disabled=apply.disabled=false}
  };
  check();
})();
