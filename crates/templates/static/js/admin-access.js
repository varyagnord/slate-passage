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
      ['auth','Авторизация','395be8','79dbc4',/auth|security|login|captcha|вход|авторизац|защит/i,'M-108 -28V-91A108 108 0 0 1 108 -91V-28','M-143 -34H143V149H-143Z','M0 37V84'],
      ['pay','Оплата','1958c7','ffbc42',/payment|stripe|invoice|paypal|sberbank|pay|оплат|плат[её]ж|касс/i,'M-166 -118H166V118H-166Z','M-166 -65H166V-23H-166Z','M-106 48H-45M82 34L100 52L139 13'],
      ['ship','Доставка','e34c25','ffd563',/delivery|shipping|достав|транспорт|сдэк/i,'M-184 -102H47V76H-184Z','M47 -49H119L184 21V76H47Z','M-133 -34H-45M-110 8H-72'],
      ['seo','Поиск и SEO','0b897c','b6ef67',/search|seo|sitemap|redirect|поиск/i,'M72 72L166 166','M100 -37A136 136 0 1 1 -172 -37A136 136 0 1 1 100 -37','M-104 -18L-58 -58L-17 -21L39 -81'],
      ['speed','Скорость','782ac9','ff9755',/speed|cache|webp|avif|ускор|кеш|кэш/i,'M-127 118A173 173 0 1 1 127 118Z','M-25 16L121 -101L24 59Z','M-121 13H-97M-76 -82L-60 -61M0 -120V-92'],
      ['catalog','Каталог','3253b2','ff995b',/catalog|каталог|товар/i,'M-160 -90L0 -179L160 -90V82L0 178L-160 82Z','M-160 -90L0 -179L160 -90L0 2Z','M0 2V170M-80 -134L79 -45V23'],
      ['sync','Обмен данными','126dad','61e6db',/import|sync|export|xml|csv|обмен|импорт|выгруз/i,'M-150 -19A158 158 0 0 1 117 -110L151 -151V-29H30L71 -69A88 88 0 0 0 -81 -19Z','M150 19A158 158 0 0 1 -117 110L-151 151V29H-30L-71 69A88 88 0 0 0 81 19Z',''],
      ['support','Общение','713fc6','f7a4da',/support|chat|telegram|sms|whatsapp|чат|отзыв|сообщ|поддерж/i,'M-174 -124H110V56H-63L-134 121V56H-174Z','M-41 -37H171V112H141V165L80 112H-41Z','M14 37H16M64 37H66M114 37H116'],
      ['analytics','Аналитика','147360','ffca46',/analytics|report|метрик|отч[её]т|аналит/i,'M-152 142V34H-80V142ZM-35 142V-13H38V142Z','M83 142V-76H156V142Z','M-162 -44L-49 -131L12 -85L136 -178M67 -178H136V-116'],
      ['design','Дизайн','bd3278','ffbd7e',/design|theme|banner|шаблон|дизайн|баннер/i,'M-167 -131H167V131H-167Z','M-167 -131H167V-53H-167ZM-114 80L-31 6L20 50L68 -7L117 80Z','M-116 -93H-115M-72 -93H-71']
    ].map(([key,label,ink,accent,pattern,...paths])=>({key,label,ink:'#'+ink,accent:'#'+accent,pattern,paths}));
    const library=get('[data-library]'),canvas=library.querySelector("canvas"),grid=get('.art-grid'),selector=get('[data-theme]');
    let catalog=[],selected=null,original='',topic='',paintId=0,painted,choice='auto',savedArt='';
    for(const theme of themes)selector.add(new Option(theme.label,theme.key));
    function paint(c,bg,img,name){
      const ctx=c.getContext('2d'),ink='#14213d';
      ctx.save();ctx.scale(c.width/1280,c.height/720);
      const grad=ctx.createLinearGradient(0,0,1240,650);
      grad.addColorStop(0,'#fffdf9');grad.addColorStop(1,(bg.ink||ink)+'40');
      ctx.fillStyle=grad;ctx.fillRect(0,0,1280,720);
      if(img){
        const scale=Math.max(1280/img.width,720/img.height);
        ctx.drawImage(img,(1280-img.width*scale)/2,(720-img.height*scale)/2,img.width*scale,img.height*scale);
        if(name){const fade=ctx.createLinearGradient(0,0,920,0);fade.addColorStop(0,'#fffffff8');fade.addColorStop(.64,'#ffffffe6');fade.addColorStop(1,'#ffffff00');ctx.fillStyle=fade;ctx.fillRect(0,0,920,720);}
      }else{
        ctx.save();ctx.translate(994,356);ctx.rotate(-.16);
        function disk(x,y,r,color){ctx.fillStyle=color;ctx.beginPath();ctx.arc(x,y,r,0,7);ctx.fill();}
        disk(0,0,249,bg.ink);disk(-174,-207,42,bg.accent);
        ctx.lineWidth=4;ctx.strokeStyle=bg.ink;ctx.beginPath();ctx.ellipse(0,0,335,261,-.65,0,7);ctx.stroke();
        disk(171,209,24,bg.accent);disk(-278,120,14,bg.ink);
        ctx.strokeStyle=ink;ctx.lineWidth=17;ctx.lineJoin='round';ctx.lineCap='round';
        for(const [i,path] of bg.paths.entries()){
          const shape=new Path2D(path);
          if(i<2){ctx.fillStyle=i?bg.accent:'#fffdf7';ctx.fill(shape);}
          ctx.stroke(shape);
        }
        if(bg.key==='ship')for(const x of [-104,112]){disk(x,82,42,ink);disk(x,82,20,'white');}
        if(bg.key==='auth')disk(0,37,23,ink);
        ctx.restore();
      }
      if(name){
        const font=' "Manrope", "Arial", sans-serif';
        let size=66,lines;
        do{
          ctx.font='800 '+size+'px'+font;lines=[''];
          for(const word of name.trim().split(/\s+/)){
            const last=lines.length-1, full=(lines[last]+' '+word).trim();
            if(ctx.measureText(full).width<630)lines[last]=full;
            else {if(lines[last])lines.push('');for(const ch of word){if(ctx.measureText(lines.at(-1)+ch).width>630)lines.push('');lines[lines.length-1]+=ch;}}
          }
          if(lines.length*size*1.17<=465)break;
          size-=2;
        }while(size>18);
        ctx.fillStyle=ink;ctx.textBaseline='middle';
        lines.forEach((v,i)=>ctx.fillText(v,68,335+(i-(lines.length-1)/2)*size*1.17,632));
        ctx.font='bold 34px'+font;ctx.fillText('Мир OpenCart',68,640);
        ctx.fillStyle=bg.ink||ink;ctx.fillRect(68,76,105,12);
      }
      ctx.restore();
    }
    function choose(key){
      const seq=++paintId;
      choice=key;
      get('.oss-mock').hidden=true;
      canvas.hidden=key==='original';
      get('[data-cover]').hidden=!canvas.hidden;
      if(canvas.hidden){selected=null;get('[data-cover]').src=original;get('[data-cover-label]').textContent='Обложка карточки';return;}
      const auto=themes.find(x=>x.pattern.test(topic))||themes.find(x=>x.pattern.test(fields.title.value))||themes[5];
      selected=catalog.find(x=>x.key===key)||auto;
      const bg=selected;
      selector.value=bg.topic||bg.key;
      get('[data-cover-label]').textContent=(key==='auto'?'Автоподбор · ':'Обложка · ')+bg.label;
      for(const b of grid.children)b.setAttribute('aria-pressed',String(b.dataset.key===bg.key));
      canvas.getContext('2d').clearRect(0,0,1280,720);
      painted=(async()=>{
        const img=bg.url?new Image():null;
        if(img){img.src=bg.url;await img.decode();}
        if(seq!==paintId)return false;
        paint(canvas,bg,img,fields.title.value);return true;
      })().catch(()=>{get('[data-bg-note]').textContent='Фон не загрузился. Выберите другой.';return false;});
    }
    function tiles(){
      grid.replaceChildren();
      for(const bg of catalog){
        const b=document.createElement('button');b.type='button';b.dataset.key=bg.key;
        const thumb=document.createElement(bg.url?'img':'canvas');
        if(bg.url){thumb.src=bg.url;thumb.alt='';thumb.loading='lazy';}
        else {thumb.width=256;thumb.height=144;paint(thumb,bg);}
        b.append(thumb,bg.label);b.onclick=()=>{dirty=true;choose(bg.key);};grid.append(b);
      }
    }
    function setupArt(data){
      library.hidden=Boolean(data.module||data.drawing);selected=null;canvas.hidden=true;
      if(library.hidden)return;
      savedArt=data.backdrop?JSON.stringify([data.backdrop,fields.title.value]):'';original=data.cover||'';topic=data.topic||'';catalog=[...themes,...(data.backgrounds||[])];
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

    const title = () => {if(selected)choose(choice);get('.oss-mock strong').textContent = fields.title.value;};
    edit.addEventListener('input', e => { dirty = true; title(); if(e.isTrusted) message.textContent='Изменения пока не сохранены.'; });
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
      delete layout.dataset.generating;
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
      if(pending){library.hidden=true;canvas.hidden=true;selected=null;}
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
      const copy = {title:fields.title.value.trim(),brief:fields.brief.value.trim(),body:fields.body.value.trim(),docs:fields.docs.value.trim(),features};
      if ((copy.docs && copy.docs.length<40) || !features.length || features.length>6 || features.some(s=>s.length<3 || s.length>180) || [copy.title,copy.body,copy.brief,...features].some(v=>/[<>]|:\/\//.test(v))) {
        message.textContent='Укажите 1–6 возможностей по 3–180 символов. В инструкции нужно минимум 40 символов. Уберите ссылки и HTML.'; message.scrollIntoView(); return;
      }
      saving = true; layout.inert = true;
      const prepare = e.submitter?.hasAttribute('data-prepare') || false;
      try {
        let composed;
        const fingerprint=JSON.stringify([choice,fields.title.value]);
        if(selected && fingerprint!==savedArt){
          message.textContent='Готовим обложку…';
          if(!await painted)throw Error();
          composed=await upload(await new Promise(resolve=>canvas.toBlob(resolve,'image/png')));
        }
        const result = await post(active.dataset.card,{revision,copy,prepare,cover_id:composed?.id,backdrop:choice});
        if(composed){savedArt=fingerprint;original=composed.url;get('[data-original]').hidden=false;}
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
