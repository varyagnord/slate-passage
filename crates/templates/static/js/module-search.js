'use strict';

const pendingModuleQueries = new Map();
const recentModuleQueries = new Map();
function moduleQuery(query, preset, language, context) {
  const key = JSON.stringify([query, preset, language, context]);
  let pending = pendingModuleQueries.get(key);
  if (!pending) {
    const endpoint = new URL('/api/v1/search/suggestions', location.origin);
    endpoint.searchParams.set('q', query);
    if (context) endpoint.searchParams.set('context',context);
    if (preset) endpoint.searchParams.set('preset', preset);
    const controller = new AbortController();
    const entry = { controller, users: new Set() };
    entry.promise = fetch(endpoint, {signal: controller.signal, headers: {Accept: 'application/json', 'Accept-Language': language}})
      .then(response => {
        if (!response.ok) throw new Error('search');
        return response.json();
      }).then(results => {
        if (recentModuleQueries.size >= 24) recentModuleQueries.delete(recentModuleQueries.keys().next().value);
        recentModuleQueries.set(key, {results, expires: performance.now() + 10_000});
        return results;
      }).finally(() => {
        if (pendingModuleQueries.get(key) === entry) pendingModuleQueries.delete(key);
      });
    pending = entry;
    pendingModuleQueries.set(key, pending);
  }
  const member = {};
  pending.users.add(member);
  return {
    promise: pending.promise,
    cancel() {
      pending.users.delete(member);
      if (!pending.users.size && pendingModuleQueries.get(key) === pending) {
        pendingModuleQueries.delete(key);
        pending.controller.abort();
      }
    },
  };
}

const initializedSearchForms = new WeakSet();
function formatPriceRub(kopecks) {
  const frac = kopecks % 100 === 0 ? 0 : 2;
  return new Intl.NumberFormat(document.documentElement.lang || 'ru', {
    style: 'currency', currency: 'RUB', minimumFractionDigits: frac, maximumFractionDigits: frac,
  }).format(kopecks / 100);
}
function initializeSearch(form) {
  initializedSearchForms.add(form);
  const {q: input, preset} = form.elements;
  const labels = form.dataset;
  const panel = form.querySelector('[data-search-panel]');
  const list = panel.querySelector('[role=listbox]');
  const status = panel.querySelector('[data-search-state]');
  const more = panel.querySelector('[type=submit]');
  const filters = panel.querySelector('[data-search-filters]');
  const clear = form.querySelector('[data-search-clear]');
  const shortcut = form.querySelector('[data-search-shortcut]');
  const context = labels.searchContext || '';
  const catalog = new URL(labels.searchMarket || form.action);
  let timer, current, active = -1;
  let rows = [];

  const query = new URLSearchParams(location.search);
  if (location.origin === catalog.origin && location.pathname === catalog.pathname) {
    input.value = query.get('q')?.slice(0, 120) ?? '';
    const candidate = [...(filters?.children ?? [])].find(button => button.dataset.preset === query.get('preset'));
    if (candidate) choose(candidate);
  }
  updateControls();

  function choose(button) {
    preset.value = button.dataset.preset;
    preset.disabled = !preset.value;
    for (const filter of filters.children) filter.setAttribute('aria-pressed', String(filter === button));
  }

  function updateControls() {
    if (clear) clear.hidden = !input.value;
    if (shortcut) shortcut.hidden = !!input.value;
    more.hidden = [...input.value.trim()].length < 2;
  }

  function select(index) {
    active = index;
    rows.forEach((row, position) => row.setAttribute('aria-selected', String(position === index)));
    if (index >= 0) {
      input.setAttribute('aria-activedescendant', rows[index].id);
      rows[index].scrollIntoView({block: 'nearest'});
    } else {
      input.removeAttribute('aria-activedescendant');
    }
  }

  function cancel() {
    clearTimeout(timer);
    current?.cancel();
    current = undefined;
  }

  function close() {
    cancel();
    panel.hidden = true;
    input.setAttribute('aria-expanded', 'false');
    select(-1);
  }

  function show(results, message) {
    list.removeAttribute('aria-busy');
    list.replaceChildren();
    rows = [];
    select(-1);
    if (context === 'docs') addGroup(labels.searchDocumentation, results.docs ?? [], true);
    addGroup(labels.searchModules, results.modules ?? [], false);
    if (context !== 'docs') addGroup(labels.searchDocumentation, results.docs ?? [], true);
    if (!context && results.blog?.length) addGroup(labels.searchBlog || 'Blog', results.blog, true);
    if (context === 'forum') addGroup(labels.searchForum, results.topics ?? [], true);
    const docsOnly = !results.modules?.length && results.docs?.length;
    if (docsOnly) more.setAttribute('formaction', form.dataset.searchDocs);
    else more.removeAttribute('formaction');
    more.textContent = docsOnly ? labels.searchAllDocs : labels.searchAll;
    status.textContent = message;
    status.hidden = !message;
    list.hidden = !rows.length;
    panel.hidden = false;
    input.setAttribute('aria-expanded', 'true');
  }

  function addGroup(label, items, docs) {
    if (!items.length) return;
    const group = document.createElement('div');
    group.setAttribute('role', 'group');
    group.setAttribute('aria-label', label);
    const heading = document.createElement('p');
    heading.className = 'module-search-group';
    heading.setAttribute('aria-hidden', 'true');
    heading.textContent = label;
    group.append(heading);
    for (const item of items) {
      const row = document.createElement('a');
      row.id = list.id + '-' + rows.length;
      row.setAttribute('role', 'option');
      row.setAttribute('aria-selected', 'false');
      row.tabIndex = -1;
      row.href = docs ? item.url : new URL(labels.searchPrefix + '/module/' + encodeURIComponent(item.slug), catalog.origin).href;
      row.className = docs ? 'module-search-doc' : 'module-search-module';
      if (!docs) {
        const thumbnail = document.createElement('span');
        thumbnail.className = 'module-search-thumb';
        if (item.cover_url && /^\/(?:static\/(?:v\/[a-f0-9]{24}\/)?products\/|media\/images\/)/.test(item.cover_url)) {
          const image = document.createElement('img');
          image.src = new URL(item.cover_url, catalog.origin).href;
          image.alt = '';
          thumbnail.append(image);
        }
        row.append(thumbnail);
      }
      const text = document.createElement('span');
      const title = document.createElement('strong');
      title.textContent = item.title;
      const summary = document.createElement('small');
      summary.textContent = docs ? item.module : [item.compatibility, item.summary].filter(Boolean).join(' · ');
      text.append(title, summary);
      row.append(text);
      if (!docs) {
        const price = document.createElement('span');
        price.className = 'module-search-price';
        price.textContent = item.price === 0 ? labels.searchFree : formatPriceRub(item.price);
        row.append(price);
      }
      rows.push(row);
      group.append(row);
    }
    list.append(group);
  }

  function schedule() {
    cancel();
    updateControls();
    const query = input.value.trim();
    const filter = preset?.value || '';
    if ([...query].length < 2) {if(context) close(); else show({}, '');return;}
    const display = items => show(items, items.modules.length || items.docs.length || items.blog?.length || items.topics?.length ? '' : labels.searchEmpty);
    const cached = recentModuleQueries.get(JSON.stringify([query, filter, labels.searchLanguage, context]));
    if (cached && performance.now() < cached.expires) {display(cached.results);return;}
    select(-1);
    panel.hidden = false;
    list.setAttribute('aria-busy','true');
    more.removeAttribute('formaction');
    more.textContent = labels.searchAll;
    timer = setTimeout(async () => {
      const request = moduleQuery(query, filter, labels.searchLanguage, context);
      current = request;
      try {
        const items = await request.promise;
        if (current === request && input.value.trim() === query && (preset?.value || '') === filter) {
          display(items);
        }
      } catch {
        if (current === request) show({}, labels.searchError);
      } finally {
        request.cancel();
        if (current === request) current = undefined;
      }
    }, 120);
  }

  filters?.addEventListener('click', (event) => {
    const button = event.target.closest('button');
    if (!button) return;
    choose(button);
    if (document.activeElement === input) schedule();
    else input.focus();
  });
  clear?.addEventListener('click', () => {
    input.value = '';
    if (document.activeElement === input) schedule();
    else input.focus();
  });
  input.addEventListener('input', (event) => {
    if (!event.isComposing) schedule();
  });
  input.addEventListener('compositionend', schedule);
  input.addEventListener('focus', schedule);
  form.addEventListener('keydown', (event) => {
    if (event.isComposing || panel.hidden) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      const dialog = form.closest('dialog[data-search-palette]');
      if (dialog?.open) dialog.close();
      else if (document.activeElement !== input) input.focus();
      close();
    } else if (event.target === input && rows.length && ['ArrowDown', 'ArrowUp'].includes(event.key)) {
      event.preventDefault();
      const direction = event.key === 'ArrowDown' ? 1 : -1;
      const next = active < 0 && direction < 0 ? rows.length - 1
        : (active + direction + rows.length) % rows.length;
      select(next);
    } else if (event.target === input && event.key === 'Enter' && active >= 0) {
      event.preventDefault();
      location.href = rows[active].href;
    }
  });
  form.addEventListener('focusout', (event) => {
    if (!form.contains(event.relatedTarget)) close();
  });
  form.addEventListener('search-close', close);
  if (document.activeElement === input) schedule();
}
function prepareSearch(event) {
  const form = event.target.closest?.('[data-module-search]');
  if (form && !initializedSearchForms.has(form)) initializeSearch(form);
}
document.addEventListener('focus',prepareSearch,true);
document.addEventListener('pointerdown',event=>{
  prepareSearch(event);
  document.querySelectorAll('[data-module-search]').forEach(form=>{
    if (!form.contains(event.target)) form.dispatchEvent(new Event('search-close'));
  });
});
document.querySelectorAll('[data-module-search]').forEach(initializeSearch);

document.addEventListener('keydown', (event) => {
  const isCmdK = (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k' && !event.altKey;
  const isSlash = event.key === '/' && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey;
  if ((!isSlash && !isCmdK) || event.defaultPrevented || event.isComposing || event.repeat) return;
  if (isSlash && event.target.closest('input, textarea, select, [contenteditable], [role="textbox"], dialog[open]')) return;
  const palette = document.querySelector('dialog[data-search-palette]');
  if (palette) {
    const heroForm = !isCmdK && document.querySelector('#task-form[data-module-search]');
    const heroVisible = heroForm && heroForm.getClientRects().length && heroForm.getBoundingClientRect().top >= 0 && heroForm.getBoundingClientRect().top < window.innerHeight * 0.7;
    if (heroVisible) {
      event.preventDefault();
      heroForm.elements.q.focus();
      return;
    }
    event.preventDefault();
    if (!palette.open) palette.showModal();
    palette.querySelector('input[name="q"]')?.focus();
    return;
  }
  const forms = [...document.querySelectorAll('[data-module-search]')];
  const visible = forms.find(form => form.getClientRects().length);
  const form = visible ?? forms.find(form => form.closest('details')?.getClientRects().length);
  if (!form) return;
  event.preventDefault();
  const menu = form.closest('details');
  if (menu) menu.open = true;
  form.elements.q.focus();
});
