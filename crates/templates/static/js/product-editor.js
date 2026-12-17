(() => {
  const root = document.querySelector('.pe');
  if (!root || root.dataset.ready) return;
  const get = selector => root.querySelector(selector);
  const form = get('#product-card'), fields = form.elements;
  const tabs = [...root.querySelectorAll('.pe-tabs a')];
  const panels = tabs.map(a => document.getElementById(a.hash.slice(1)));
  if (!panels.every(p => p && root.contains(p))) return;
  const grid = get('.pe-grid'), preview = get('.pe-preview');
  function activate(i, update = true) {
    if (i < 0) i = 0;
    grid.hidden = !form.contains(panels[i]);
    panels.forEach((p,j) => {
      p.hidden = j !== i;
      tabs[j].setAttribute('aria-selected', String(j === i));
      tabs[j].tabIndex = i === j ? 0 : -1;
    });
    const bar = get('.pe-tabs');
    const box = tabs[i].getBoundingClientRect(), viewport = bar.getBoundingClientRect();
    if (box.left < viewport.left || box.right > viewport.right)
      bar.scrollLeft += box.left - viewport.left - 10;
    if (update) history.replaceState(history.state,'',tabs[i].hash);
  }
  function fromHash() {
    activate(tabs.findIndex(a => a.hash === (location.hash === '#test-copy' ? '#license' : location.hash)),false);
  }
  get('.pe-tabs').setAttribute('role','tablist');
  tabs.forEach((tab,i) => {
    tab.id = 'tab-' + panels[i].id;
    tab.setAttribute('role','tab');
    tab.setAttribute('aria-controls', panels[i].id);
    panels[i].setAttribute('role','tabpanel');
    panels[i].setAttribute('aria-labelledby', tab.id);
    tab.addEventListener('click', e => {
      if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
      e.preventDefault();
      activate(i);
    });
    tab.addEventListener('keydown', e => {
      const n = tabs.length;
      const next = {ArrowRight:(i+1)%n, ArrowLeft:(i+n-1)%n, Home:0, End:n-1}[e.key];
      if (!Number.isInteger(next)) return;
      e.preventDefault();
      activate(next);
      tabs[next].focus();
    });
  });
  const checks = [...root.querySelectorAll('.pe-check a')];
  checks.forEach(link => link.addEventListener('click', e => {
    e.preventDefault();
    const i = tabs.findIndex(a => a.hash === link.hash);
    activate(i);
    (panels[i].querySelector(':invalid:not(fieldset)') || panels[i].querySelector('input:not([type=hidden]),textarea')).focus();
  }));
  window.addEventListener('hashchange', fromHash);
  const translit = 'a b v g d e yo zh z i y k l m n o p r s t u f h ts ch sh sch _ y _ e yu ya'.split(' ');
  function slug(text) {
    return text.toLowerCase().replace(/[а-яё]/g, c => translit['абвгдеёжзийклмнопрстуфхцчшщъыьэюя'.indexOf(c)])
      .replace(/_/g,'-').replace(/[^a-z0-9]+/g,'-').slice(0,80).replace(/^-|-$/g,'');
  }
  const encoder = new TextEncoder();
  const priceFormat = new Intl.NumberFormat('ru-RU',{maximumFractionDigits:2});
  const summaryCount = get('[data-length=summary]'), bodyCount = get('[data-length=content]');
  const snippet = get('.pe-snippet');
  function refresh() {
    const title = fields.title.value.trim(), description = fields.summary.value.trim();
    const raw = fields.price.value.trim().replace(',','.'), price = Number(raw);
    const valid = /^\d{1,10}(\.\d{0,2})?$/.test(raw) && price <= 9999999.99;
    fields.price.setCustomValidity(valid ? '' : 'Введите от 0 до 9 999 999,99 ₽, максимум две цифры после запятой.');
    fields.title.setCustomValidity([...title].length >= 3 ? '' : 'Введите минимум три символа.');
    fields.summary.setCustomValidity(description ? '' : 'Добавьте краткое описание.');
    const bytes = encoder.encode(fields.content.value.replace(/\r?\n/g,'\r\n')).length;
    fields.content.setCustomValidity(bytes > 60000 ? 'Сократите описание до 60 000 байт.' : fields.content.value.trim() ? '' : 'Добавьте описание модуля.');
    summaryCount.textContent = fields.summary.value.length + ' из 400';
    bodyCount.textContent = bytes.toLocaleString('ru-RU') + ' из 60 000 байт';
    get('.pe-preview h3').textContent = title || 'Название модуля';
    get('.pe-preview p').textContent = description || 'Здесь появится краткое описание';
    get('.pe-preview strong').textContent = !valid ? 'Цена не указана' : price ? priceFormat.format(price)+' ₽' : 'Бесплатно';
    const letter = get('.pe-letter');
    if (letter) letter.textContent = Array.from(title)[0]?.toUpperCase() || 'М';
    snippet.querySelector('strong').textContent = fields.search_title.value.trim() || title || 'Название модуля';
    snippet.querySelector('span').textContent = 'miropencart.ru/module/' + fields.slug.value;
    snippet.querySelector('p').textContent = fields.search_description.value.trim() || description;
    checks.forEach(link => {
      const ok = !get(link.hash).querySelector(':invalid');
      link.dataset.ok = String(ok);
      link.setAttribute('aria-label',link.textContent + (ok ? ', заполнено' : ', проверьте поля'));
    });
  }
  let manual = !!fields.slug.value;
  const changed = new Set();
  function mark(f) {
    if (!f) return;
    changed.add(f);
    if (f === form) {
      get('.pe-save span').removeAttribute('data-error');
      get('.pe-save span').textContent = 'Есть несохранённые изменения';
    }
  }
  root.addEventListener('input', e => {
    const el = e.target;
    if (el.form !== form) { mark(el.form); return; }
    if (el === fields.slug) manual = !!el.value;
    if (el === fields.title && !manual && !fields.slug.readOnly) fields.slug.value = slug(el.value);
    if (el.name || el.matches('[data-faq-question],[data-faq-answer],[data-extra-sections] input')) mark(form);
    refresh();
  });
  for (const button of root.querySelectorAll('[data-tag]')) button.addEventListener('click', () => {
    const el = fields.content, tag = button.dataset.tag;
    const start = el.selectionStart, end = el.selectionEnd;
    const text = el.value.slice(start,end) || 'Текст';
    const before = tag === 'ul' ? '<ul>\n<li>' : '<'+tag+'>';
    const after = tag === 'ul' ? '</li>\n</ul>' : '</'+tag+'>';
    el.setRangeText(before + text + after,start,end);
    el.focus();
    el.setSelectionRange(start+before.length,start+before.length+text.length);
    el.dispatchEvent(new Event('input',{bubbles:true}));
  });
  let first = false;
  form.addEventListener('invalid', e => {
    if (first) return;
    first = true;
    setTimeout(() => { first = false; },0);
    const field = e.target;
    const panel = field.closest('[data-panel]');
    activate(panels.indexOf(panel));
    const details = field.closest('details');
    if (details) details.open = true;
    get('.pe-save span').textContent = field.validationMessage;
  }, true);
  form.addEventListener('keydown',e => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
      e.preventDefault(); refresh(); form.requestSubmit();
    }
  });
  const archive = get('#releases input[type=file]');
  archive?.addEventListener('change', () => {
    const file = archive.files[0];
    archive.setCustomValidity(!file ? '' : file.name.length > 120 || !/^[a-zA-Z0-9_-][a-zA-Z0-9_.-]*\.zip$/.test(file.name)
      ? 'Проверьте имя архива. Пример — module-1.2.zip.' : file.size > 32*1024*1024 ? 'Архив превышает 32 МиБ.' : '');
    if (!archive.validity.valid) archive.reportValidity();
  });
  const gallery = get('[data-gallery-form]');
  if (gallery) {
    const watch = new MutationObserver(() => mark(gallery));
    for (const list of gallery.querySelectorAll('ol')) watch.observe(list,{childList:true});
    get('#gallery').addEventListener('media-uploaded',() => mark(gallery));
    gallery.addEventListener('click', e => {
      if (e.target.closest('button[type=button]')) mark(gallery);
    });
  }
  root.addEventListener('click',e => {
    if (e.target.closest('[data-faq-remove]')) { mark(form); queueMicrotask(refresh); }
  },true);
  window.addEventListener('beforeunload', e => {
    if (changed.size) { e.preventDefault(); e.returnValue = true; }
  });
  root.addEventListener('submit',async e => {
    if (e.defaultPrevented) return;
    const other = [...changed].some(f => f !== e.target);
    if (other && !confirm('В другой форме остались изменения. Продолжить без их сохранения?')) {
      e.preventDefault(); return;
    }
    if (e.target !== form) { changed.clear(); return; }
    e.preventDefault();
    if (root.inert) return;
    const status = get('.pe-save span');
    const body = new URLSearchParams(new FormData(form));
    root.inert = true;
    form.setAttribute('aria-busy','true');
    status.removeAttribute('data-error');
    status.textContent = 'Сохраняем…';
    try {
      const response = await fetch(form.action, {
        method:'POST', body, headers:{'X-Module-Editor':'1'}, mode:'same-origin',
        redirect:'error', signal:AbortSignal.timeout(30000)
      });
      const data = await response.json();
      if (response.status === 400 && typeof data.message === 'string') {
        status.dataset.error = '';
        status.textContent = data.message;
        if (data.message.includes('адрес модуля')) {
          activate(0);
          requestAnimationFrame(() => fields.slug.focus());
        }
        return;
      }
      if (!response.ok || !/^\/(seller|admin)\/modules\/[a-f0-9-]{36}$/.test(data.path)) throw Error();
      changed.clear();
      // A fragment-only navigation would leave stale controls and a busy indicator.
      if (location.pathname === data.path && !location.search) location.reload();
      else location.assign(data.path + (fields.slug.readOnly ? location.hash : ''));
    } catch {
      status.dataset.error = '';
      status.textContent = 'Сохранение не подтверждено. Данные остались в форме. Проверьте соединение и список модулей.';
    } finally {
      root.inert = false;
      form.removeAttribute('aria-busy');
    }
  });
  document.addEventListener('click',e => {
    for (const pop of root.querySelectorAll('.pe-more[open],.pe-help[open]'))
      if (!pop.contains(e.target)) pop.open = false;
  });
  root.addEventListener('keydown', e => {
    const pop = e.target.closest('.pe-more,.pe-help');
    if (e.key === 'Escape' && pop) { pop.open = false; pop.querySelector('summary').focus(); }
  });
  get('.pe-extra').hidden = get('[data-extra-sections]').hidden;
  const wide = matchMedia('(min-width:851px)');
  preview.open = wide.matches;
  wide.addEventListener('change', e => { preview.open = e.matches; });
  for (const el of root.querySelectorAll('.pe-aside,.pe-format,.pe-snippet')) el.hidden = false;
  root.dataset.ready = 'true';
  fromHash();
  refresh();
})();
