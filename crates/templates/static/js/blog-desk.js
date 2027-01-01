(() => {
  const form=document.querySelector('form[data-writing-editor]');
  function openPanel(){const panel=document.getElementById(location.hash.slice(1));if(panel instanceof HTMLDetailsElement)panel.open=true}
  openPanel();window.addEventListener('hashchange',openPanel);
  const dates=document.querySelector('.blog-filter');
  if (dates) dates.addEventListener('input',()=>{
    const {since,until}=dates.elements;
    since.max=until.value;
    until.min=since.value;
  });
  if (!form) return;
  const title=document.getElementById('post-title');
  if(title && !CSS.supports('field-sizing','content')){
    const resize=()=>{title.style.height='auto';title.style.height=title.scrollHeight+'px'};
    title.addEventListener('input',resize);
    window.addEventListener('resize',resize);
    document.fonts.ready.then(resize);
    resize();
  }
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
      if(!text.miro?.insertImage(media.url,label)) text.setRangeText(markup,at,at,'end');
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
  function metrics(){
    const n=Array.from(text.value.trim()).length;
    $('article-metrics').textContent=n+' знаков · '+Math.ceil(n/1200)+' мин чтения · заголовков '+(text.value.match(/^#{2,4}\s/gm)||[]).length+(text.value.includes('Требует проверки')?' · Остались пометки ИИ':'');
  }
  metrics();
  const dialog=$('channel-view'), ticket=$('channel-ticket'), summary=$('channel-summary');
  let active, prepared='', previewInput='', timer, expires=0;
  const snapshot=()=>JSON.stringify({text:text.value,cover:cover.value.trim(),title:$('post-title').value,
    excerpt:$('post-excerpt').value,slug:$('post-slug')?.value||form.dataset.slug,channels:true});
  function reset(){
    active?.abort();
    active=null;
    clearTimeout(timer);
    prepared=previewInput=ticket.value='';
    summary.textContent='';
    $('sample-apply').hidden=$('sample-reset').hidden=true;
  }
  form.addEventListener('input',()=>{
    if((prepared||previewInput) && snapshot()!==(previewInput||prepared)){
      const frozen=!!ticket.value;
      reset();
      if(frozen)summary.textContent='Статья изменилась. Выберите анонсы заново или оставьте автоматическую подготовку.';
    }
    metrics();
  });
  form.addEventListener('submit',event=>{
    if(event.submitter?.hasAttribute('formnovalidate') || !form.elements.announce.checked) {
      ticket.value=''; return;
    }
    if(ticket.value && snapshot()!==prepared){
      event.preventDefault();
      reset();
      summary.textContent='Статья изменилась. Проверьте анонсы ещё раз.';
      $('channel-preview').focus();
    }
  });
  function element(tag,label,cls){
    const node=document.createElement(tag);
    if(label)node.textContent=label;
    if(cls)node.className=cls;
    return node;
  }
  // An inert template is never inserted into the page. Copy only text and
  // supported formatting; links in the preview are deliberately non-interactive.
  function formatted(parent,html){
    const template=document.createElement('template');
    template.innerHTML=html;
    function append(node,out){
      for(const child of node.childNodes){
        if(child.nodeType===Node.TEXT_NODE)out.append(document.createTextNode(child.data));
        else if(child.nodeType===Node.ELEMENT_NODE){
          const name=child.localName;
          if(!['b','strong','i','em','mark','blockquote','code','pre','s','u','a'].includes(name)){
            out.append(document.createTextNode(child.textContent));continue;
          }
          const dest=name==='a'?element('span','','sample-link'):element(name);
          append(child,dest);out.append(dest);
        }
      }
    }
    append(template.content,parent);
  }
  function show(sample){
    const section=element('section','','message-sample');
    const name=sample.provider==='telegram'?'Telegram':sample.provider==='vk'?'VK':'MAX';
    section.append(element('h3',name+(sample.channel&&sample.channel!==name?' · '+sample.channel:'')),
      element('p',sample.source+(sample.shortened?' · Подпись сокращена':''),'sample-meta'));
    const card=element('div','','sample-post');
    if(sample.cover){
      const cover=element('img');cover.alt='Обложка анонса';cover.width=1280;cover.height=720;
      cover.src=sample.cover;card.append(cover);
    }
    const body=element('div','','sample-copy');
    if(sample.rich)formatted(body,sample.text);
    else body.textContent=sample.text;
    card.append(body);
    if(sample.button)card.append(element('div',sample.button+' ↗','sample-action'));
    section.append(card);
    return section;
  }
  $('channel-preview').hidden=false;
  $('channel-preview').onclick=()=>preview(false);
  $('sample-ai').onclick=()=>preview(true);
  $('sample-close').onclick=()=>dialog.close();
  dialog.addEventListener('close',()=>{active?.abort();active=null;previewInput='';});
  $('sample-reset').onclick=()=>{reset();summary.textContent='Анонсы подготовятся при публикации.'};
  $('sample-apply').onclick=()=>{
    if(!previewInput || previewInput!==snapshot() || !$('sample-apply').dataset.token)return;
    prepared=previewInput;ticket.value=$('sample-apply').dataset.token;
    if(Date.now()>=expires){reset();dialog.close();summary.textContent='Подготовьте анонсы заново. Срок выбора истёк.';return;}
    summary.textContent='Текст выбран до '+new Date(expires).toLocaleTimeString('ru',{hour:'2-digit',minute:'2-digit'})+'. Для отправки отметьте флажок анонсов.';
    $('sample-reset').hidden=false;
    clearTimeout(timer);
    timer=setTimeout(()=>{reset();summary.textContent='Срок выбора истёк. Подготовьте анонсы заново.'},expires-Date.now());
    dialog.close();
  };
  async function preview(ai){
    active?.abort();
    const ctrl=active=new AbortController();
    const status=$('channel-status'), apply=$('sample-apply'), generate=$('sample-ai');
    previewInput=snapshot();
    if(!dialog.open)dialog.showModal();
    $('sample-grid').replaceChildren();
    $('dzen-sample').replaceChildren();
    $('sample-others').replaceChildren();
    $('sample-extra').open=false;
    $('sample-extra').hidden=apply.hidden=generate.hidden=true;
    apply.dataset.token='';
    status.textContent=ai?'Редактор готовит отдельные тексты для каналов…':'Проверяем настройки каналов…';
    try{
      const response=await fetch(form.dataset.preview,{method:'POST',headers:{'Content-Type':'application/json'},
        body:JSON.stringify({...JSON.parse(previewInput),ai}),signal:ctrl.signal,cache:'no-store'});
      if(!response.ok)throw Error();
      const sample=await response.json();
      if(ctrl.signal.aborted || previewInput!==snapshot())return;
      const {samples,valid,ai:available,ticket:token,minutes}=sample.distribution;
      expires=Date.now()+minutes*60000;
      for(const item of samples){
        const vk=item.provider==='vk';
        $(vk?'sample-others':'sample-grid').append(show(item));
      }
      $('dzen-sample').innerHTML=sample.dzen;
      $('sample-dzen-note').textContent=sample.notice;
      $('sample-extra').hidden=false;
      apply.dataset.token=token;
      apply.hidden=!token;
      generate.hidden=!available||!valid;
      generate.textContent=ai?'Попробовать ещё раз':'Подготовить с ИИ';
      status.textContent=!valid?'Заполните заголовок, адрес, анонс и текст статьи. Сейчас показан пример.':
        !samples.some(s=>s.on)?'Нет подключённых каналов для блога. Показаны примеры.':
        token?(available&&!ai?'Используйте обычный текст или подготовьте свой анонс для каждого канала с ИИ. ':'Ничего не отправлено. ')+'Выбор действует '+minutes+' мин.':
        available&&!ai?'Это обычный анонс. Чтобы увидеть окончательные версии, подготовьте их с ИИ.':
        'Предпросмотр без сохранения. При публикации анонсы будут подготовлены заново.';
    }catch{
      if(!ctrl.signal.aborted)status.textContent='Не удалось подготовить анонсы. Проверьте вход и попробуйте ещё раз.';
    }
  }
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
      const {job,phase,online,attached}=await res.json();
      const busy=phase==='queued'||phase==='running'||phase==='attaching';
      const original=form.elements.initial_cover;
      if(attached && original && cover.value===original.value && cover.value!==attached){
        cover.value=original.value=attached;
        cover.dispatchEvent(new Event('change'));
      }
      const selected=phase==='ready' && !!attached && cover.value===attached;
      button.disabled=busy;
      button.textContent=busy?'Готовим обложку…':phase==='ready'?'Создать другой вариант':'Создать обложку';
      state.textContent=({
        empty:'Укажите предмет или действие без заголовка и надписей. Вариант появится здесь и будет доступен 14 дней.',
        queued:'Задание в очереди. Можно закрыть страницу и вернуться позже.',
        running:'Готовим иллюстрацию. Текст можно продолжать редактировать.',
        failed:'Три попытки не удались. Проверьте Red и повторите.',
        attaching:'Прикрепляем обложку к черновику…',
        ready:selected?'Обложка уже прикреплена. При необходимости можно создать другой вариант.':'Обложка готова. Выберите её и сохраните черновик. Новый вариант заменит этот предпросмотр.'
      })[phase];
      if(!online && (busy||phase==='empty'))state.textContent+=' Red пока не на связи.';
      image.hidden=apply.hidden=document.getElementById('edit-art').hidden=phase!=='ready';
      if(selected)image.hidden=apply.hidden=true;
      if(phase==='ready')image.dataset.job=job;
      if(phase==='ready' && !selected)image.src='/admin/blog/illustrations/'+job;
      if(busy)timer=setTimeout(check,phase==='attaching'?3000:12000);
    }catch{
      state.textContent='Не удалось проверить очередь. Повторим через минуту.';
      timer=setTimeout(check,60000);
    }finally{pending=false}
  }
  document.addEventListener('visibilitychange',()=>{if(!document.hidden)check()});
  document.getElementById('edit-run').onclick=()=>submitArt(true);
  button.onclick=()=>submitArt(false);
  async function submitArt(edit){
    if(saving||pending)return;
    const prompt=edit?document.getElementById('edit-instruction').value.trim():document.getElementById('art-scene').value.trim().replace(/\s+/g,' ').slice(0,900);
    if(prompt.length<8){state.textContent='Опишите сюжет подробнее, хотя бы в 8 символах.';return}
    saving=button.disabled=apply.disabled=true;
    try{
      const res=await fetch(url,{method:'POST',body:new URLSearchParams(edit?{
        prompt,source:image.dataset.job,quality:document.getElementById('edit-quality').value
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

(() => {
  const box = document.getElementById('external-adapt-box');
  if (!box) return;
  const form = box.closest('form');
  const statusEl = document.getElementById('adapt-status');
  const wrapEl = document.getElementById('adapt-result-wrap');
  const titleEl = document.getElementById('adapt-title');
  const bodyEl = document.getElementById('adapt-body');
  const listEl = document.getElementById('adapt-checklist');
  const copyBtn = document.getElementById('adapt-copy');
  const buttons = Array.from(box.querySelectorAll('[data-adapt-target]'));
  let busy = false;

  const setDisabled = (flag) => {
    busy = flag;
    buttons.forEach((b) => { b.disabled = flag; });
  };

  buttons.forEach((btn) => {
    btn.addEventListener('click', async () => {
      if (busy) return;
      const target = btn.dataset.adaptTarget;
      const title = (document.getElementById('post-title')?.value || '').trim();
      const excerpt = (document.getElementById('post-excerpt')?.value || '').trim();
      const content = (form?.elements?.content?.value || '').trim();
      const slug = (document.getElementById('post-slug')?.value || form?.dataset?.slug || '').trim();
      if (!title || content.length < 120) {
        statusEl.textContent = 'Сначала заполните заголовок и текст статьи (минимум 120 знаков).';
        return;
      }
      setDisabled(true);
      statusEl.textContent = 'Готовим адаптацию под площадку…';
      try {
        const res = await fetch('/admin/blog/adapt-external', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          cache: 'no-store',
          body: JSON.stringify({ target, title, excerpt, content, slug }),
        });
        const data = await res.json().catch(() => null);
        if (!res.ok || !data || !data.body) {
          statusEl.textContent = (data && data.message) || 'Не удалось выполнить адаптацию. Проверьте настройки ИИ.';
          return;
        }
        titleEl.value = data.title || title;
        bodyEl.value = data.body;
        listEl.replaceChildren();
        (Array.isArray(data.checklist) ? data.checklist : []).forEach((item) => {
          const li = document.createElement('li');
          li.textContent = String(item);
          listEl.appendChild(li);
        });
        wrapEl.hidden = false;
        statusEl.textContent = 'Адаптация готова. Проверьте факты перед публикацией на внешней площадке.';
      } catch {
        statusEl.textContent = 'Ошибка соединения при обращении к ИИ-редактору.';
      } finally {
        setDisabled(false);
      }
    });
  });

  if (copyBtn) {
    copyBtn.addEventListener('click', async () => {
      const text = (titleEl.value ? titleEl.value + '\n\n' : '') + (bodyEl.value || '');
      if (!text.trim()) return;
      try {
        await navigator.clipboard.writeText(text);
        statusEl.textContent = 'Текст скопирован в буфер обмена.';
      } catch {
        bodyEl.select();
        statusEl.textContent = 'Выделили текст — нажмите Ctrl+C для копирования.';
      }
    });
  }
})();
