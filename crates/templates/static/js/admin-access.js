(() => {
  const status = document.querySelector('[data-access-status]');
  const accept = document.querySelector('[data-accept-access]');
  if (accept) {
    const token = location.hash.slice(1);
    if (/^[A-Za-z0-9_-]{43}$/.test(token)) {
      accept.elements.token.value = token;
      accept.querySelector('button.primary-button').disabled = false;
      const check = () => accept.elements.confirm.setCustomValidity(
        accept.elements.password.value === accept.elements.confirm.value ? '' : 'Пароли должны совпадать.'
      );
      accept.addEventListener('input', check);
    } else {
      accept.hidden = true;
      status.textContent = 'Откройте ссылку целиком или попросите владельца выдать новую.';
    }
  }

  document.querySelector('[data-copy-access]')?.addEventListener('click', async () => {
    const field = document.querySelector('[data-access-secret]');
    try {
      await navigator.clipboard.writeText(field.value);
      status.textContent = 'Скопировано';
    } catch {
      field.select();
      status.textContent = 'Скопируйте выделенный текст.';
    }
  });

  const oss = document.querySelector('[data-oss-curator-root]');
  const list = oss || document.querySelector('[data-access-list]');
  if (!list) return;
  if (oss) {
    const promptField = oss.querySelector('#oss-copy-prompt');
    if (promptField) {
      const reset = oss.querySelector('[data-reset-prompt]');
      const note = oss.querySelector('#oss-prompt-note');
      const count = oss.querySelector('[data-prompt-count]');
      const hint = note.textContent;
      let previous;
      function updatePrompt() {
        promptField.setCustomValidity(promptField.value.trim() ? '' : 'Введите задание или верните исходный текст.');
        count.textContent = promptField.value.length + ' / ' + promptField.maxLength;
        reset.disabled = previous === undefined && promptField.value === promptField.dataset.default;
        reset.textContent = previous === undefined ? 'Вернуть исходный текст' : 'Отменить сброс';
        note.textContent = previous === undefined ? hint : 'Исходный текст восстановлен. Нажмите «Сохранить настройки», чтобы применить его.';
      }
      reset.hidden = false;
      reset.addEventListener('click', () => {
        if (previous === undefined) {
          previous = promptField.value;
          promptField.value = promptField.dataset.default;
        } else {
          promptField.value = previous;
          previous = undefined;
        }
        promptField.scrollTop = 0;
        oss.querySelector('#oss-settings-status').textContent = '';
        updatePrompt();
      });
      promptField.addEventListener('input', () => {
        previous = undefined;
        oss.querySelector('#oss-settings-status').textContent = '';
        updatePrompt();
      });
      promptField.form.addEventListener('submit', () => {
        previous = undefined;
        updatePrompt();
      });
      updatePrompt();
    }
    const modal = oss.querySelector('#oss-preview');
    const get = selector => modal.querySelector(selector);
    const edit = get('[data-copy]');
    const fields = edit.elements;
    const message = get('[data-result]');
    const layout = get('.oss-layout');
    let active, revision, dirty, saving;
    const themes=[
      ['auth','Авторизация',/auth|security|login|captcha|вход|авторизац|защит/i],
      ['pay','Оплата',/payment|stripe|invoice|paypal|sberbank|pay|оплат|плат[её]ж|касс/i],
      ['ship','Доставка',/delivery|shipping|достав|транспорт|сдэк/i],
      ['seo','Поиск и SEO',/search|seo|sitemap|redirect|поиск/i],
      ['speed','Скорость',/speed|cache|webp|avif|ускор|кеш|кэш/i],
      ['catalog','Каталог',/catalog|каталог|товар/i],
      ['sync','Обмен данными',/import|sync|export|xml|csv|обмен|импорт|выгруз/i],
      ['support','Общение',/support|chat|telegram|sms|whatsapp|чат|отзыв|сообщ|поддерж/i],
      ['analytics','Аналитика',/analytics|report|метрик|отч[её]т|аналит/i],
      ['design','Дизайн',/design|theme|banner|шаблон|дизайн|баннер/i]
    ].map(([key,label,pattern])=>({key,label,pattern}));
    const library=get('[data-library]'),proofImage=get("[data-photo]"),grid=get('.art-grid'),selector=get('[data-theme]');
    let catalog=[],selected=null,original='',topic='',choice='auto',savedArt='';
    for(const theme of themes)selector.add(new Option(theme.label,theme.key));
    const endpoint='/admin/oss-curator/covers';
    function preview(node,notice){
      let timer,seq=0,url,controller;
      return (data,ready)=>{
        clearTimeout(timer);controller?.abort();
        const key=++seq;
        if(!data){if(url)URL.revokeObjectURL(url);return;}
        notice.textContent='Готовим предварительный просмотр…';
        timer=setTimeout(async()=>{
          try{
            controller=new AbortController();
            const r=await fetch(endpoint+'/preview',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(data),signal:AbortSignal.any([controller.signal,AbortSignal.timeout(30000)])});
            if(!r.ok||!r.headers.get('Content-Type')?.startsWith('image/avif'))throw Error();
            const blob=await r.blob();
            if(seq!==key)return;
            if(url)URL.revokeObjectURL(url);
            node.src=url=URL.createObjectURL(blob);
            await node.decode();
            if(seq===key){notice.textContent='';ready?.(url);}
          }catch{if(seq===key)notice.textContent='Не удалось обновить обложку. Проверьте фон, длину текста и символы.';}
        },420);
      };
    }
    const renderPreview=preview(proofImage,get('[data-bg-note]'));
    const headline=get('[data-headline]'),tagline=get('[data-tagline]');
    const recipe=()=>({theme:selected.key,title:headline.value.trim()||fields.title.value.trim(),subtitle:tagline.value.trim()});
    const redraw=()=>{dirty=true;if(selected)choose(choice)};
    // Keep saved lettering and manual edits separate from the AI suggestion.
    function coverLines(copy) {
      const clean = (value, limit) => {
        if(typeof value !== 'string' || /[<>\u0000-\u001f]|:\/\//.test(value))return '';
        const text=value.trim().replace(/\s+/gu,' ').replace(/[.。]$/u,'');
        return [...text].length<=limit ? text : '';
      };
      const title=clean(copy.title,160);
      const parts=title.split(/:\s+|\s+[—–-]\s+/u);
      const name=clean(copy.headline,35)||clean(parts[0],35)||title;
      const candidates=[copy.tagline,parts.slice(1).join(' — '),copy.brief,...(Array.isArray(copy.features)?copy.features:[])];
      const benefit=candidates.map(v=>clean(v,60)).find(v=>v && ![name,title].some(n=>n && v.toLowerCase()===n.toLowerCase()) && !(name && v.toLowerCase().startsWith(name.toLowerCase()+' ')))||'';
      return {headline:name,tagline:benefit};
    }
    const applyLines=get('[data-apply-lines]');
    let suggested, keepLines=false;
    function propose(copy, saved) {
      suggested=coverLines(copy);
      if(saved!==undefined)keepLines=Boolean(saved);
      if(saved || !keepLines){
        headline.value=saved?.title??suggested.headline;
        tagline.value=saved?.subtitle??suggested.tagline;
      }
      syncLines();
    }
    function syncLines(){
      applyLines.hidden=!suggested?.headline || (headline.value===suggested.headline && tagline.value===suggested.tagline);
    }
    applyLines.onclick=()=>{
      if(!suggested)return;
      headline.value=suggested.headline;
      tagline.value=suggested.tagline;
      keepLines=false;
      syncLines();
      redraw();
    };
    for(const input of [headline,tagline])input.oninput=()=>{keepLines=true;syncLines();redraw();};

    const panel=oss.querySelector('.cover-studio'),find=s=>panel.querySelector(s),field=n=>find('[name="'+n+'"]');
    const notify=find('[data-feedback]'),download=find('[data-download]'),sample=preview(find('[data-sample]'),notify);
    const select=field('module'),language=field('lang'),format=field('shape'),theme=field('theme');
    const names=['brand','quality','enabled','social','portrait','square','prompt'];
    let state,record;
    function settings(){
      return Object.fromEntries(names.map(n=>[n,field(n).type==='checkbox'?field(n).checked:n==='quality'?Number(field(n).value):field(n).value]));
    }
    function draft(){return {theme:theme.value,title:field('headline').value.trim(),subtitle:field('tagline').value.trim()};}
    function draw(){
      download.hidden=true;
      sample({layout:draft(),shape:format.value,brand:field('brand').value,quality:Number(field('quality').value)},src=>{download.href=src;download.hidden=false;});
    }
    function display(){
      record=state.modules?.find(m=>m.id===select.value);if(!record)return;
      const lang=language.value,lock=record.overrides?.[lang],versions=record.versions||[];
      const current=lock||versions.find(v=>v.lang===lang&&v.shape==='wide')?.caption||record.layout||{title:record.title,theme:'catalog'};
      theme.value=current.theme;field('headline').value=current.title;field('tagline').value=current.subtitle||'';
      find('[data-hint]').textContent=lang?(lock?'Ручная версия закреплена.':'Сохранение закрепит этот текст только для выбранного языка. Если перевод ещё не готов, показан исходный текст.'):'Общий текст переведём после публикации. Закреплённые версии сохранятся. Оригинал останется доступен.';
      find('[data-reset]').textContent=lang?'Переводить автоматически':'Вернуть оригинал';
      find('[data-reset]').disabled=lang?!lock:!record.layout;
      find('[data-apply]').disabled=!!lang&&!record.layout;
      const grid=find('.cover-versions');grid.replaceChildren();
      for(const [code,label] of state.languages){
        const version=versions.find(v=>v.lang===code&&v.shape===format.value);
        const tile=document.createElement('button');tile.type='button';
        tile.textContent=label+(record.overrides?.[code]?' · закреплено':'');
        const status=document.createElement('small');
        if(version?.url){const img=new Image();img.loading='lazy';img.src=version.url;img.alt='';tile.prepend(img);}
        status.textContent=version?.error||(version?.url?Math.ceil(version.bytes/1024)+' КБ':record.layout?'Ещё не создана':'Нет макета');
        tile.append(status);tile.onclick=()=>{language.value=code;display();field('headline').focus();};grid.append(tile);
      }
      draw();
    }
    async function load(){
      try{
        const r=await fetch(endpoint,{cache:'no-store'});if(!r.ok)throw Error();
        state=await r.json();
        const id=select.value,lang=language.value;
        select.replaceChildren(...(state.modules||[]).map(m=>new Option(m.title,m.id)));
        if(id)select.value=id;
        language.replaceChildren(new Option('Общий макет',''),...state.languages.map(([c,n])=>new Option(n,c)));
        language.value=lang;
        theme.replaceChildren(...themes.map(t=>new Option(t.label,t.key)),...(state.backgrounds||[]).map(([id,n])=>new Option(n,id)));
        for(const n of names)field(n)[field(n).type==='checkbox'?'checked':'value']=state.settings[n];
        find('[data-controls]').hidden=false;display();
      }catch{notify.textContent='Не удалось получить список обложек.';}
    }
    async function apply(data){
      find('[data-controls]').inert=true;
      try{await post(endpoint,data);await load();notify.textContent='Сохранено.';}
      catch{notify.textContent='Не удалось сохранить. Проверьте поля и актуальность версии.';}
      finally{find('[data-controls]').inert=false;}
    }
    panel.ontoggle=()=>{if(panel.open&&!state)load();};
    select.onchange=()=>{language.value='';display();};language.onchange=display;
    format.onchange=()=>{const l=draft();display();theme.value=l.theme;field('headline').value=l.title;field('tagline').value=l.subtitle;draw();};
    for(const n of ['headline','tagline','theme','brand','quality'])field(n).oninput=draw;
    find('[data-settings]').onclick=()=>apply({settings:settings()});
    find('[data-reload]').onclick=load;
    const update=l=>record&&apply({module:record.id,revision:record.revision,lang:language.value,layout:l});
    find('[data-apply]').onclick=()=>update(draft());
    find('[data-reset]').onclick=()=>{if(language.value||confirm('Вернуть первоначальную обложку и удалить индивидуальные макеты этого модуля?'))update(null);};
    function choose(key){

      choice=key;
      get('.oss-mock').hidden=true;
      proofImage.hidden=key==='original';
      get('[data-cover]').hidden=!proofImage.hidden;
      get('[data-lettering]').hidden=proofImage.hidden;
      if(proofImage.hidden){renderPreview(null);selected=null;get('[data-cover]').src=original;get('[data-cover-label]').textContent='Обложка карточки';return;}
      const auto=themes.find(x=>x.pattern.test(topic))||themes.find(x=>x.pattern.test(fields.title.value))||themes[5];
      selected=catalog.find(x=>x.key===key)||auto;
      const bg=selected;
      selector.value=bg.topic||bg.key;
      get('[data-cover-label]').textContent=(key==='auto'?'Автоподбор · ':'Обложка · ')+bg.label;
      for(const b of grid.children)b.setAttribute('aria-pressed',String(b.dataset.key===bg.key));
      renderPreview({layout:recipe(),shape:'wide'});
    }
    function tiles(){
      grid.replaceChildren();
      for(const bg of catalog){
        const b=document.createElement('button');b.type='button';b.dataset.key=bg.key;
        const thumb=new Image();
        thumb.src=bg.url||'/static/cover-themes/'+bg.key+'.avif';thumb.alt='';thumb.loading='lazy';

        b.append(thumb,bg.label);b.onclick=()=>{dirty=true;choose(bg.key);};grid.append(b);
      }
    }
    function setupArt(data){
      library.hidden=Boolean(data.module||data.drawing);selected=null;proofImage.hidden=true;
      propose(data.copy||{},data.layout||null);
      if(library.hidden)return;
      headline.placeholder=fields.title.value;
      savedArt=data.layout?JSON.stringify([data.backdrop,data.layout]):'';original=data.cover||'';topic=data.topic||'';catalog=[...themes,...(data.backgrounds||[])];
      get('[data-original]').hidden=!original;get('[data-bg-note]').textContent='';
      library.querySelector('details').open=false;
      get('[data-bg-name]').value='';tiles();choose(data.backdrop||(original?'original':'auto'));
    }
    get('[data-auto-art]').onclick=()=>{dirty=true;choose('auto');};
    get('[data-original]').onclick=()=>{dirty=true;choose('original');};
    async function upload(blob){
      const res=await fetch('/admin/media/upload?cover=true',{method:'POST',body:blob,signal:AbortSignal.timeout(90000)});
      if(!res.ok||res.redirected)throw Error();
      return res.json();
    }
    get('[data-bg-file]').onchange=async e=>{
      const file=e.target.files[0];if(!file)return;
      const note=get('[data-bg-note]'),start=session;
      e.target.value='';
      if(file.size>20971520){note.textContent='Выберите файл меньше 20 МБ.';return;}
      const label=get('[data-bg-name]').value.trim()||file.name.split('.')[0].slice(0,60)||'Фон';
      const topic=selector.value;
      note.textContent='Добавляем фон…';library.inert=true;
      try{
        const {id}=await upload(file);
        const bg=await post('/admin/oss-curator/backgrounds',{image:id,label,topic});
        if(start!==session)return;
        catalog=[bg,...catalog.filter(x=>x.key!==bg.key)];tiles();choose(bg.key);dirty=true;
        note.textContent='Фон добавлен. Сохраните изменения, чтобы применить его.';
      }catch{if(start===session)note.textContent='Не удалось добавить фон. Нужна статичная картинка от 640 × 360.';}
      finally{library.inert=false;}
    };

    const title = () => {headline.placeholder=fields.title.value;if(selected&&!headline.value)choose(choice);get('.oss-mock strong').textContent = fields.title.value;};
    edit.addEventListener('input', e => { dirty = true; if(e.target===fields.title)title(); if(e.isTrusted) message.textContent='Изменения пока не сохранены.'; });
    function close() {
      if (saving && !layout.dataset.generating) return;
      if (saving && !confirm('Закрыть окно? Задание уже отправлено. Несохранённые правки и ответ с текстом будут потеряны.')) return;
      if (saving || !dirty || confirm('Закрыть без сохранения правок?')) modal.close();
    }
    modal.addEventListener('cancel', e => { e.preventDefault(); close(); });
    get('[data-close]').onclick = close;
    oss.addEventListener('change', e => {
      if (!e.target.matches('.oss-choice select')) return;
      const field = e.target.form.elements.comment;
      field.required = e.target.value === 'other';
      field.hidden = !field.required;
      if (field.required) field.focus();
      else field.value = '';
    });
    const prompt = get('[data-prompt]');
    const guide = get('[data-guide]');
    function write(field, value) {
      field.value = value || '';
      field.dispatchEvent(new Event('input',{bubbles:true}));
    }
    let pollTimer, customPrompt=false, session=0, polling=0;
    const suggest=()=>'Горизонтальная обложка модуля «'+fields.title.value+'» для магазина OpenCart. Покажи назначение модуля через один предмет в действии. Светлый фон, кобальтовый и оранжевый акценты. Без надписей, букв и логотипов.';
    prompt.addEventListener('input',()=>{customPrompt=true;});
    fields.title.addEventListener('input',()=>{if(!customPrompt)prompt.value=suggest();});
    modal.addEventListener('close',()=>{
      renderPreview(null);delete layout.dataset.generating;
      session++;
      polling++;
      clearTimeout(pollTimer);
      saving=false;
      layout.inert=false;
    });
    function drawing(row,data){
      clearTimeout(pollTimer);
      const pending=!!data.drawing;
      const button=get('[data-generate="cover"]');
      const status=get('[data-art-status]');
      if(pending){library.hidden=true;proofImage.hidden=true;selected=null;}
      else if(library.hidden && !data.module && !edit.inert)setupArt(data);
      const cycle=++polling;
      button.disabled=get('[data-prepare]').disabled=pending;
      button.textContent=pending?'Обложка в работе…':data.cover?'Перегенерировать обложку':'Создать обложку';
      get('[data-refresh-art]').hidden=!pending;
      status.textContent=pending?'Можно редактировать и сохранять текст, готовить инструкцию и менять задание для следующей обложки. Создать черновик можно после обработки.':data.artFailed?'Не удалось создать обложку. Измените задание и попробуйте ещё раз.':'';
      if(!pending){
        if(data.cover && /^\/(?![\/\\])/.test(data.cover)){
          get('.oss-mock').hidden=true;
          get('[data-cover]').src=data.cover;
          get('[data-cover]').hidden=false;
          get('[data-cover-label]').textContent='Обложка карточки';
          button.textContent='Перегенерировать обложку';
        }
        return;
      }
      async function refresh(){
        if(cycle!==polling || row!==active || !modal.open)return;
        clearTimeout(pollTimer);
        const check=get('[data-refresh-art]');
        check.disabled=true;
        try {
          const update=await read(row);
          if(cycle===polling && row===active && modal.open){
            drawing(row,update);
            if(!update.drawing && !update.artFailed) status.textContent='Обложка сохранена.';
          }
        } catch {
          if(cycle!==polling)return;
          status.textContent='Нет связи. Проверим снова через 8 секунд.';
          pollTimer=setTimeout(refresh,8000);
        } finally {check.disabled=false;}
      }
      get('[data-refresh-art]').onclick=refresh;
      pollTimer=setTimeout(refresh,8000);
    }
    function describe(copy) {
      fields.title.value = copy.title || '';
      if(!customPrompt) prompt.value=suggest();
      fields.brief.value = copy.brief || '';
      fields.features.value = (copy.features || []).join('\n');
      write(fields.body,copy.body);
      title();
    }
    modal.addEventListener('click',async e=>{
      const button = e.target.closest('[data-generate]');
      if (!button || saving) return;
      const kind = button.dataset.generate;
      if (kind==='cover' && prompt.value.trim().length<10) {
        message.textContent='Опишите обложку хотя бы в 10 символах.';
        prompt.focus(); return;
      }
      if (kind==='docs' && fields.docs.value && !confirm('Заменить текущую инструкцию новым текстом?')) return;
      if (kind==='text' && fields.body.value && !confirm('Заменить название, описание и возможности? Инструкция останется без изменений.')) return;
      const current=session;
      saving=true; layout.inert=true;
      layout.dataset.generating=kind;
      message.textContent=kind==='cover'?'Создаём обложку…':'Изучаем файлы выбранной версии…';
      message.scrollIntoView({block:'nearest'});
      try {
        const result=await post(active.dataset.card+'/generate',{revision,kind,prompt:kind==='cover'?prompt.value.trim():''});
        if(current!==session || !modal.open)return;
        if(kind==='cover'){
          customPrompt=true; drawing(active,result);
          message.textContent='Обложка в очереди. Можно сохранить текст и закрыть окно.';
        }else{
          if(kind==='docs') write(fields.docs,result.copy.docs);
          else {
            describe(result.copy);
            if(!library.hidden){
              propose(result.copy);
              headline.placeholder=fields.title.value;
              redraw();
            }
            if(!fields.docs.value && result.copy.docs){write(fields.docs,result.copy.docs); guide.open=true;}
          }
          message.textContent='Проверьте новый текст и сохраните изменения.';
        }
      } catch {
        if(current!==session || !modal.open)return;
        message.textContent='Не удалось выполнить задание. Проверьте подключение ИИ и материалы автора. Повторить можно через 30 секунд.';
      } finally {
        if(current===session){
          delete layout.dataset.generating;
          saving=false; layout.inert=false;
          if(!button.disabled)button.focus({preventScroll:true});
        }
      }
    });
    function show(row, data) {
      selected=null;revision = data.revision;
      const copy = data.copy || {};
      describe({...copy,title:copy.title || row.querySelector('h3').innerText.replace(' ↗','')});
      write(fields.docs,copy.docs);
      guide.open=Boolean(copy.docs || data.autoDocs);
      dirty=false;
      const linked=Boolean(data.module);
      edit.inert=linked;
      get('[data-art]').hidden=linked;
      for(const b of edit.querySelectorAll('[data-generate]')) b.hidden=linked;
      customPrompt=Boolean(data.prompt);
      prompt.value=data.prompt || suggest();
      get('[data-generate="cover"]').textContent=data.cover?'Перегенерировать обложку':'Создать обложку';
      for (const f of edit.querySelectorAll('input,textarea')) f.readOnly = linked;
      edit.querySelector('.oss-buttons').hidden = linked;
      get('[data-editor]').hidden = !linked;
      if (linked) get('[data-editor]').href = '/admin/modules/' + data.module;
      get('[data-source]').href = row.dataset.sourceUrl;
      const screens = data.screens || [];
      const shots = get('[data-shots]');
      shots.replaceChildren();
      screens.forEach((name,i) => {
        const a = document.createElement('a'), img = new Image();
        a.href = row.dataset.card + '/' + data.candidate + '/' + i;
        a.target = '_blank'; a.rel = 'noopener';
        img.alt = name; img.loading = 'lazy'; img.src = a.href;
        a.append(img); shots.append(a);
      });
      if (!screens.length) shots.textContent = 'Появятся после испытания архива на стенде.';
      const cover = get('[data-cover]');
      const actual = /^\/(?![\/\\])/.test(data.cover || '');
      get('.oss-mock').hidden = actual || screens.length > 0;
      cover.hidden = !get('.oss-mock').hidden;
      get('[data-cover-label]').textContent = actual ? 'Обложка карточки' : screens.length ? 'Вариант по первому снимку' : 'Макет обложки';
      if (!cover.hidden) cover.src = actual ? data.cover : shots.firstChild.href + '?cover=1';
      const stage = {review:'Ожидает решения после испытаний',queued:'В очереди', running:'Идёт проверка', passed:'Проверка пройдена', failed:'Проверка не пройдена', published:'Опубликовано', reverted:'Версия отменена', approved:'Одобрено'};
      get('[data-stage]').textContent = data.candidate ? 'Версия ' + data.version + ' · ' + (stage[data.state] || 'Проверьте отчёт в карточке') :
        linked ? 'Для снимков нужна проверка в лаборатории. Обычная загрузка ZIP в карточку её не запускает.' :
        'Создадим бесплатную карточку с этим текстом. Покупатели её пока не увидят. Для проверки понадобится установочный архив.';
      const publish = get('[data-publish]');
      publish.hidden = !(data.status === 'published' && data.state === 'published' && screens.length);
      publish.action = row.dataset.card.replace(/card$/, 'publish');
      publish.elements.slug.value = data.slug || '';
      message.textContent = linked ? 'Текст перенесён. Дальнейшие правки вносите в карточке.' :
        revision ? 'Сверьте описание с данными автора перед созданием карточки.' :
        data.pending ? 'ИИ готовит текст. Можно начать писать самостоятельно.' : 'Текст пока не готов. Заполните поля вручную или проверьте настройки ИИ для черновиков.';
      drawing(row,data);setupArt(data);
      layout.hidden = false;
    }
    async function read(row) {
      const res = await fetch(row.dataset.card, {cache:'no-store',signal:AbortSignal.timeout(15000),headers:{Accept:'application/json'}});
      if (!res.ok || res.redirected) throw new Error();
      return res.json();
    }
    oss.addEventListener('click', async e => {
      const row = e.target.closest('[data-open-card]')?.closest('article');
      if (!row) return;
      const opening=++session;
      modal.scrollTop=0; active = row; dirty = false; layout.hidden = true;
      message.textContent = 'Загружаем карточку…';
      modal.showModal();
      try {
        const data = await read(row);
        if (opening===session && modal.open && row === active && !dirty) show(row,data);
      } catch { if(opening===session)message.textContent = 'Не удалось открыть карточку. Обновите страницу.'; }
    });
    edit.addEventListener('submit',async e => {
      e.preventDefault();
      if (saving) return;
      const features = fields.features.value.split('\n').map(s=>s.trim()).filter(Boolean);
      const copy = {headline:suggested?.headline||'',tagline:suggested?.tagline||'',title:fields.title.value.trim(),brief:fields.brief.value.trim(),body:fields.body.value.trim(),docs:fields.docs.value.trim(),features};
      if ((copy.docs && copy.docs.length<40) || !features.length || features.length>6 || features.some(s=>s.length<3 || s.length>180) || [copy.title,copy.body,copy.brief,...features].some(v=>/[<>]|:\/\//.test(v))) {
        message.textContent='Укажите 1–6 возможностей по 3–180 символов. В инструкции нужно минимум 40 символов. Уберите ссылки и HTML.'; message.scrollIntoView(); return;
      }
      saving = true; layout.inert = true;
      const prepare = e.submitter?.hasAttribute('data-prepare') || false;
      try {
        const art=selected?recipe():null;
        const fingerprint=JSON.stringify([choice,art]);
        const changed=art && fingerprint!==savedArt;
        const result = await post(active.dataset.card,{revision,copy,prepare,layout:changed?art:null,backdrop:choice});
        if(changed){keepLines=true;savedArt=fingerprint;original=result.cover;get('[data-original]').hidden=false;}
        revision = result.revision; dirty = false;
        active.querySelector('[data-short]').textContent = copy.brief;
        active.querySelector('[data-copy-state]').textContent = '';
        if (prepare) {
          active.querySelector('[data-open-card]').textContent = 'Карточка и проверка';
          show(active,{...result,copy,cover:original||get("[data-cover]").getAttribute("src")});
        } else message.textContent = 'Изменения сохранены.';
      } catch {message.textContent = 'Не удалось сохранить. Проверьте поля и скопируйте правки перед обновлением страницы. Возможно, текст уже изменился.';}
      finally {saving = false; layout.inert = false; message.scrollIntoView({block:'nearest'});}
    });
    const report = oss.querySelector('#oss-autopilot-status');
    async function refresh(row, attempt) {
      if (!row.isConnected) return;
      try {
        const data = await read(row);
        if (data.copy?.brief) {
          row.querySelector('[data-short]').textContent = data.copy.brief;
          row.querySelector('[data-copy-state]').textContent = '';
          if (modal.open && active===row && !revision && !dirty && !saving) show(row,data);
          return;
        }
        if (attempt < 12 && (data.pending || attempt < 2)) {
          if (data.pending) row.querySelector('[data-copy-state]').textContent = ' · ИИ готовит текст';
          setTimeout(()=>refresh(row,attempt+1),7000);
        } else row.querySelector('[data-copy-state]').textContent = ' · Пока без текста ИИ';
      } catch { row.querySelector('[data-copy-state]').textContent = ' · Обновите страницу'; }
    }
    function checkRows() {
      for (const row of report.querySelectorAll('[data-pending]')) {
        delete row.dataset.pending;
        setTimeout(()=>refresh(row,0),1200);
      }
    }
    new MutationObserver(checkRows).observe(report,{childList:true});
    checkRows();
  }
  for (const select of list.querySelectorAll('select[name=mode]')) {
    select.addEventListener('change', () => {
      select.form.querySelector('[data-password-warning]').hidden = select.value !== 'password';
    });
  }
  async function post(url, data) {
    const res = await fetch(url, {signal:AbortSignal.timeout(100000),method:'POST', headers:{'Content-Type':'application/json', Accept:'application/json'}, body:JSON.stringify(data)});
    if (!res.ok || res.redirected) throw new Error();
    return res.json();
  }
  if (oss) {
    oss.addEventListener('change', e => {
      if (!e.target.matches('select[name=reason]')) return;
      const field = e.target.form.elements.comment;
      field.required = e.target.value === 'other';
      field.placeholder = field.required ? 'Укажите причину' : 'Необязательно';
    });
  }
  let busy = false;
  let approved = false;
  list.addEventListener('submit', async event => {
    if (event.target.method === 'dialog') return;
    if (oss && event.target.matches('[data-copy]')) return;
    if (approved) { approved = false; return; }
    if (oss && event.submitter?.getAttribute('formaction') === '/admin/oss-curator/check') return;
    if (oss && event.target.elements.edit_sources && !event.target.querySelector('details input[type=checkbox]:checked:not([name=wordstat_api])')) {
      event.preventDefault();
      event.stopImmediatePropagation();
      document.getElementById('oss-settings-status').textContent = 'Выберите хотя бы один источник тем помимо Вордстата.';
      return;
    }
    if (oss && event.target.matches('[data-oss-review]')) {
      status.textContent = '';
      const replace = event.target.elements.namedItem('replace');
      if (replace) {
        replace.value = event.submitter?.hasAttribute('data-replace') ? '1' : '';
        if (replace.value) event.submitter.textContent = 'Ищем замену…';
      }
      return;
    }
    if (oss && event.target.matches('[data-oss-discovery]')) {
      status.textContent = '';
      document.getElementById('oss-autopilot-status').textContent = 'Ищем подходящие репозитории…';
      return;
    }
    event.preventDefault();
    if (oss) event.stopImmediatePropagation();
    if (busy) return;
    const form = event.target;
    const button = event.submitter;
    if (oss) {
      form.before(status);
      status.textContent = '';
    }
    if (button?.value === 'mail' && !form.elements.email.value.trim()) {
      form.elements.email.focus();
      status.textContent = 'Введите адрес для письма.';
      return;
    }
    busy = true;
    try {
      const {ready, method} = await post('/admin/security/verify', {});
      if (!ready && method === 'password') {
        const dialog = document.querySelector('#staff-confirm-password');
        const field = dialog.querySelector('input');
        field.value = '';
        dialog.returnValue = '';
        const closed = new Promise(resolve => dialog.addEventListener('close', resolve, {once:true}));
        dialog.showModal();
        field.focus();
        await closed;
        const data = new URLSearchParams({password:field.value});
        field.value = '';
        if (dialog.returnValue !== 'ok') return;
        const response = await fetch('/admin/security/password', {method:'POST', headers:{Accept:'application/json'}, body:data});
        if (!response.ok || response.redirected) throw new Error();
      } else if (!ready) {
        status.textContent = 'Подтвердите действие ключом владельца.';
        const {options, action} = await post('/admin/passkey/start', {});
        if (action !== 'authenticate') throw new Error();
        const key = await navigator.credentials.get({publicKey:PublicKeyCredential.parseRequestOptionsFromJSON(options.publicKey)});
        await post('/admin/passkey/finish', {credential:key.toJSON()});
      }
      if (oss) {
        status.textContent = '';
      }
      approved = true;
      form.requestSubmit(button || undefined);
      approved = false;
    } catch {
      status.textContent = 'Действие не выполнено. Проверьте подтверждение входа и повторите попытку.';
    } finally { busy = false; approved = false; }
  }, Boolean(oss));
})();
