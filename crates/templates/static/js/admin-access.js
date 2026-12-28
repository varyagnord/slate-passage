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
    const modal = oss.querySelector('#oss-preview');
    const get = selector => modal.querySelector(selector);
    const edit = get('[data-copy]');
    const fields = edit.elements;
    const message = get('[data-result]');
    const layout = get('.oss-layout');
    let active, revision, dirty, saving;
    const title = () => {get('.oss-mock strong').textContent = fields.title.value;};
    edit.addEventListener('input', () => { dirty = true; title(); });
    function close() {
      if (!saving && (!dirty || confirm('Закрыть без сохранения правок?'))) modal.close();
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
    function show(row, data) {
      revision = data.revision;
      const copy = data.copy || {};
      fields.title.value = copy.title || row.querySelector('h3').innerText.replace(' ↗','');
      fields.brief.value = copy.brief || '';
      fields.body.value = copy.body || '';
      fields.features.value = (copy.features || []).join('\n');
      title();
      const linked = Boolean(data.module);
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
      layout.hidden = false;
    }
    async function read(row) {
      const res = await fetch(row.dataset.card, {headers:{Accept:'application/json'}});
      if (!res.ok || res.redirected) throw new Error();
      return res.json();
    }
    oss.addEventListener('click', async e => {
      const row = e.target.closest('[data-open-card]')?.closest('article');
      if (!row) return;
      active = row; dirty = false; layout.hidden = true;
      message.textContent = 'Загружаем карточку…';
      modal.showModal();
      try {
        const data = await read(row);
        if (row === active && !dirty) show(row,data);
      } catch { message.textContent = 'Не удалось открыть карточку. Обновите страницу.'; }
    });
    edit.addEventListener('submit',async e => {
      e.preventDefault();
      if (saving) return;
      const features = fields.features.value.split('\n').map(s=>s.trim()).filter(Boolean);
      const copy = {title:fields.title.value.trim(),brief:fields.brief.value.trim(),body:fields.body.value.trim(),features};
      if (!features.length || features.length>6 || features.some(s=>s.length<3 || s.length>180) || [copy.title,copy.body,copy.brief,...features].some(v=>/[<>]|:\/\//.test(v))) {
        message.textContent='Укажите 1–6 возможностей по 3–180 символов. Уберите ссылки и разметку.'; message.scrollIntoView(); return;
      }
      saving = true; edit.inert = true;
      const prepare = e.submitter?.hasAttribute('data-prepare') || false;
      try {
        const result = await post(active.dataset.card,{revision,copy,prepare});
        revision = result.revision; dirty = false;
        active.querySelector('[data-short]').textContent = copy.brief;
        active.querySelector('[data-copy-state]').textContent = '';
        if (prepare) {
          active.querySelector('[data-open-card]').textContent = 'Карточка и проверка';
          show(active,{...result,copy});
        } else message.textContent = 'Текст сохранён.';
      } catch {message.textContent = 'Не удалось сохранить. Проверьте поля и скопируйте правки перед обновлением страницы. Возможно, текст уже изменился.';}
      finally {saving = false; edit.inert = false; message.scrollIntoView({block:'nearest'});}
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
    const res = await fetch(url, {method:'POST', headers:{'Content-Type':'application/json', Accept:'application/json'}, body:JSON.stringify(data)});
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
