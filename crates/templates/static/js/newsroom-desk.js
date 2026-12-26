(() => {
  const root = document.querySelector('[data-newsroom-root]');
  if (!root) return;

  let activeFilter = 'all';

  function applyFilter(filter) {
    activeFilter = filter || 'all';
    const buttons = [...root.querySelectorAll('[data-run-filter]')];
    const cards = [...root.querySelectorAll('[data-run-card]')];
    const emptyMsg = root.querySelector('[data-run-filter-empty]');
    const earlierDetails = root.querySelector('.nr-earlier-runs');

    for (const b of buttons) {
      b.classList.toggle('is-active', (b.dataset.runFilter || 'all') === activeFilter);
    }

    let visible = 0;
    for (const card of cards) {
      const kind = card.dataset.runKind || '';
      const match =
        activeFilter === 'all' ||
        (activeFilter === 'ready' && (kind === 'ready' || kind === 'digest')) ||
        kind === activeFilter;
      card.hidden = !match;
      if (match) visible += 1;
    }

    if (earlierDetails && activeFilter !== 'all') {
      earlierDetails.open = true;
    }
    if (emptyMsg) {
      emptyMsg.hidden = visible > 0;
    }
  }

  // Delegated click handler survives HTMX 4 outerMorph swaps seamlessly
  root.addEventListener('click', (event) => {
    const btn = event.target instanceof Element ? event.target.closest('[data-run-filter]') : null;
    if (!btn) return;
    applyFilter(btn.dataset.runFilter || 'all');
  });

  // Preserve chosen status filter after every HTMX 4 morph
  document.addEventListener('htmx:after:swap', (event) => {
    const target = event.detail?.target || event.target;
    if (target && (target.id === 'nr-live-region' || root.contains(target))) {
      applyFilter(activeFilter);
    }
  });

  // Unsaved settings indicator on the sticky Save bar
  const form = root.querySelector('[data-newsroom-form]');
  const dirtyNote = root.querySelector('[data-dirty-note]');
  if (form) {
    const markDirty = () => {
      if (dirtyNote) dirtyNote.hidden = false;
    };
    form.addEventListener('input', markDirty);
    form.addEventListener('change', markDirty);
  }

  // Clear dirty indicator & refresh sidebar badges after HTMX 4 server save
  document.addEventListener('miro:newsroom-saved', (event) => {
    const action = event.detail?.action || '';
    if (dirtyNote && (action === 'save' || action === 'preset_ru_ecom')) {
      dirtyNote.hidden = true;
    }
    document.dispatchEvent(new Event('miro:nav-counts-refresh'));
  });

  // Surface HTMX 4 validation errors (e.g. 400 when a run is already active) via live toast
  root.addEventListener('htmx:after:request', (event) => {
    const status = event.detail?.xhr?.status ?? event.detail?.response?.status ?? 200;
    if (status >= 400) {
      const msg =
        status === 409
          ? 'Настройки были изменены в другой вкладке. Обновите страницу.'
          : 'Не удалось выполнить действие. Проверьте поля или дождитесь завершения текущего запуска.';
      document.dispatchEvent(new CustomEvent('miro:toast', { detail: { message: msg, tone: 'error' } }));
    }
  });

  // Real-time Axum SSE (/admin/newsroom/stream) -> HTMX 4 outerMorph transition:true
  const sseUrl = root.dataset.sseUrl || '/admin/newsroom/stream';
  let es = null;
  let reconnectTimer = null;
  let morphTimer = null;
  let backoffMs = 1500;

  function morphLiveRegion() {
    if (morphTimer !== null) clearTimeout(morphTimer);
    morphTimer = window.setTimeout(() => {
      morphTimer = null;
      if (document.hidden) return;
      if (window.htmx && typeof window.htmx.ajax === 'function') {
        window.htmx.ajax('GET', '/admin/newsroom', {
          target: '#nr-live-region',
          select: '#nr-live-region',
          swap: 'outerMorph transition:true',
        });
      }
    }, 250);
  }

  function closeStream() {
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    if (es) {
      es.close();
      es = null;
    }
  }

  function connectStream() {
    if (document.hidden || typeof window.EventSource !== 'function') return;
    closeStream();
    try {
      es = new EventSource(sseUrl);
    } catch {
      return;
    }
    es.addEventListener('connected', () => {
      backoffMs = 1500;
    });
    es.addEventListener('newsroom', (event) => {
      morphLiveRegion();
      try {
        const data = JSON.parse(event.data || '{}');
        if (data.phase === 'done' || data.phase === 'failed') {
          document.dispatchEvent(new Event('miro:nav-counts-refresh'));
        }
      } catch {}
    });
    es.addEventListener('error', () => {
      closeStream();
      if (document.hidden) return;
      const delay = Math.min(20000, backoffMs);
      backoffMs = Math.min(20000, backoffMs * 2);
      reconnectTimer = window.setTimeout(connectStream, delay);
    });
  }

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      closeStream();
    } else {
      connectStream();
      const region = document.getElementById('nr-live-region');
      if (region?.dataset.newsroomActive === '1') {
        morphLiveRegion();
      }
    }
  });

  window.addEventListener('pagehide', closeStream);
  connectStream();
})();
