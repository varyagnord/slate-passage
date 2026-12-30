(() => {
  const palette = document.getElementById('staff-quick');
  if (!palette) return;
  const search = document.getElementById('staff-search');
  const links = [...palette.querySelectorAll('a')];
  const empty = document.getElementById('staff-search-empty');
  const fold = (text) => text.toLocaleLowerCase('ru').replaceAll('ё', 'е');
  function filter() {
    const query = fold(search.value.trim());
    for (const link of links) {
      link.hidden = !fold(`${link.textContent} ${link.dataset.group}`).includes(query);
    }
    empty.hidden = links.some((link) => !link.hidden);
  }
  search.addEventListener('input', filter);
  palette.addEventListener('close', () => { search.value = ''; filter(); });
  palette.addEventListener('keydown', (event) => {
    const visible = links.filter((link) => !link.hidden);
    if (!visible.length) return;
    if (event.key === 'Enter' && event.target === search) {
      event.preventDefault();
      visible[0].click();
    }
    if (!['ArrowDown', 'ArrowUp'].includes(event.key)) return;
    event.preventDefault();
    const index = visible.indexOf(event.target);
    if (event.key === 'ArrowUp' && index <= 0) search.focus();
    else visible[Math.min(index + (event.key === 'ArrowDown' ? 1 : -1), visible.length - 1)].focus();
  });
  document.addEventListener('keydown', (event) => {
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey || event.key.toLowerCase() !== 'k') return;
    if (document.querySelector('dialog[open]:not(#staff-quick)')) return;
    event.preventDefault();
    if (palette.open) palette.close(); else palette.showModal();
  });
  if (!('commandForElement' in HTMLButtonElement.prototype)) {
    for (const button of document.querySelectorAll('[commandfor]')) {
      button.addEventListener('click', () => document.getElementById(button.getAttribute('commandfor')).showModal());
    }
  }
})();

// Use delegated events so the connections panel also works after HTMX swaps.
document.addEventListener('change', async ({target: input}) => {
  if (!(input instanceof HTMLInputElement) || !input.matches('[data-oauth-file]')) return;
  const file = input.files?.[0], form = input.form;
  if (!file || !form) return;
  const status = form.querySelector('[data-oauth-status]');
  input.disabled = true;
  try {
    if (file.size > 32768) throw Error();
    const app = JSON.parse(await file.text()).web;
    if (typeof app?.client_id !== 'string' || !app.client_id.endsWith('.apps.googleusercontent.com') ||
        app.client_id.length > 240 || typeof app.client_secret !== 'string' || !app.client_secret.trim() ||
        app.client_secret.length > 512) throw Error();
    if (!Array.isArray(app.redirect_uris) || !app.redirect_uris.includes(input.dataset.oauthFile)) {
      status.textContent = 'В настройках Google добавьте адрес возврата ниже и скачайте JSON повторно.';
      return;
    }
    form.elements.client_id.value = app.client_id;
    form.elements.client_secret.value = app.client_secret;
    status.textContent = 'Поля заполнены. Проверьте права и нажмите «Подключить через OAuth».';
  } catch {
    status.textContent = 'Нужен JSON веб-приложения из раздела «Клиенты» Google Cloud.';
  } finally {
    input.value = '';
    input.disabled = false;
  }
});

// Sidebar collapsible groups (persisted per admin, active group always stays open)
(() => {
  const sidebarStorageName = 'staff-nav-collapsed-v1';
  const groups = [...document.querySelectorAll('.staff-sidebar details[data-nav-group]')];
  if (!groups.length) return;
  let collapsed = new Set();
  try {
    const raw = JSON.parse(localStorage.getItem(sidebarStorageName) || '[]');
    if (Array.isArray(raw)) collapsed = new Set(raw);
  } catch {}

  for (const details of groups) {
    const name = details.dataset.navGroup || '';
    const hasCurrent = Boolean(details.querySelector('[aria-current="page"]'));
    if (collapsed.has(name) && !hasCurrent) {
      details.open = false;
    }
    details.addEventListener('toggle', () => {
      if (details.open) collapsed.delete(name);
      else collapsed.add(name);
      try { localStorage.setItem(sidebarStorageName, JSON.stringify([...collapsed])); } catch {}
    });
  }
})();

// Non-blocking live-synced actionable sidebar badges (/admin/nav-counts backed by Moka L1 + WS/SSE events)
(() => {
  const slots = [...document.querySelectorAll('[data-nav-badge]')];
  if (!slots.length) return;
  let timer = null;
  let lastFetch = 0;

  function renderCounts(counts) {
    if (!counts || typeof counts !== 'object') return;
    for (const slot of slots) {
      const path = slot.dataset.navBadge || '';
      const value = Number(counts[path] || 0);
      if (value > 0) {
        slot.textContent = value > 99 ? '99+' : String(value);
        slot.hidden = false;
      } else {
        slot.hidden = true;
      }
    }
  }

  function refreshCounts(force = false) {
    const now = Date.now();
    if (!force && now - lastFetch < 3000) return;
    lastFetch = now;
    fetch('/admin/nav-counts', { cache: 'no-store', redirect: 'error' })
      .then((res) => (res.ok ? res.json() : null))
      .then(renderCounts)
      .catch(() => {});
  }

  function scheduleRefresh(delay = 350) {
    if (document.hidden) return;
    if (timer !== null) clearTimeout(timer);
    timer = window.setTimeout(() => {
      timer = null;
      refreshCounts(true);
    }, delay);
  }

  refreshCounts(true);
  document.addEventListener('miro:inbox', () => scheduleRefresh(400));
  document.addEventListener('miro:unread-sync', () => scheduleRefresh(400));
  document.addEventListener('miro:nav-counts-refresh', () => scheduleRefresh(250));
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && Date.now() - lastFetch > 10000) {
      refreshCounts(true);
    }
  });
})();

// Insert at the caret without replacing the editor’s existing brief.
document.addEventListener('click', event => {
  const button = event.target.closest('button[data-demand-topic]');
  const field = button?.form?.elements.namedItem('topic');
  if (!(field instanceof HTMLTextAreaElement)) return;
  const pos = field.selectionEnd;
  const text = (pos && !/\s$/.test(field.value.slice(0, pos)) ? ' ' : '') +
    button.dataset.demandTopic + (pos < field.value.length ? ' ' : '');
  field.focus();
  if (field.value.length + text.length > field.maxLength) return;
  field.setRangeText(text, pos, pos, 'end');
  field.dispatchEvent(new Event('input', { bubbles: true }));
});

// Deep links remain usable without JavaScript.
(() => {
  function showChatSection() {
    const nav = document.querySelector('nav a[href="#keeper"]')?.parentElement;
    if (!nav || !document.querySelector('#keeper form[action="/admin/chat/guard"]')) return;
    const sections = {
      feed: [document.querySelector('#feed')?.closest('section'), document.querySelector('#archives')],
      checks: [document.querySelector('#checks')],
      limits: [document.querySelector('#limits')],
      keeper: [document.querySelector('#keeper')],
      settings: [document.querySelector('#settings')?.nextElementSibling, document.querySelector('#messengers')]
    };
    const hash = location.hash.slice(1);
    const active = Object.hasOwn(sections, hash) ? hash :
      hash === 'messengers' || sections.settings[0]?.querySelector('[role=status]') ? 'settings' : 'feed';
    for (const [name,nodes] of Object.entries(sections)) {
      for (const node of nodes) if (node) node.hidden = active !== name;
      const link = nav.querySelector('a[href="#'+name+'"]');
      if (!link) continue;
      if (active === name) link.setAttribute('aria-current','page');
      else link.removeAttribute('aria-current');
    }
    if (active === 'keeper') sections.keeper[0].querySelector('details').open = true;
    if (hash && !['messengers','archives'].includes(hash)) nav.scrollIntoView({block:'nearest'});
  }
  showChatSection();
  window.addEventListener('hashchange', showChatSection);
  document.addEventListener('htmx:afterSwap', showChatSection);
})();
