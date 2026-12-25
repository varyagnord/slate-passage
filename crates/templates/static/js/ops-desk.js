/* Live SSE listener for /admin/ops (v42) — HTMX 4 outerMorph, visibility-aware, zero polling. */
(function () {
  const root = document.querySelector('[data-ops-root]');
  if (!root || typeof EventSource === 'undefined') return;
  const url = root.getAttribute('data-sse-url');
  if (!url) return;

  let source = null;
  let timer = null;
  let disposed = false;

  function setStatus(label) {
    const el = document.querySelector('[data-ops-live-label]');
    if (el) el.textContent = label;
  }

  function scheduleRefresh() {
    if (timer || document.hidden) return;
    timer = window.setTimeout(() => {
      timer = null;
      if (window.htmx && typeof window.htmx.ajax === 'function') {
        window.htmx.ajax('GET', window.location.pathname, {
          target: '[data-ops-root]',
          swap: 'outerMorph',
        });
      }
    }, 650);
  }

  function connect() {
    if (disposed || source || document.hidden) return;
    source = new EventSource(url, { withCredentials: true });
    source.addEventListener('connected', () => setStatus('Поток подключён'));
    source.addEventListener('ops', () => scheduleRefresh());
    source.addEventListener('error', () => setStatus('Переподключение…'));
  }

  function disconnect() {
    if (timer) {
      window.clearTimeout(timer);
      timer = null;
    }
    if (source) {
      source.close();
      source = null;
    }
  }

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      disconnect();
      setStatus('Пауза (вкладка скрыта)');
    } else {
      connect();
      scheduleRefresh();
    }
  });

  window.addEventListener('pagehide', () => {
    disposed = true;
    disconnect();
  });

  connect();
})();
