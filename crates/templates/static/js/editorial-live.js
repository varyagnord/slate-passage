(() => {
  const root = document.querySelector('[data-editorial-console]');
  if (!root) return;

  const wsPath = root.getAttribute('data-ws-url') || '/admin/editorial/ws';
  const listUrl = root.getAttribute('data-list-url') || '/admin/editorial';
  const badge = root.querySelector('[data-editorial-ws-state]');
  let timer = null;

  function setStatus(text) {
    if (badge) badge.textContent = text;
  }

  function refreshDraftList() {
    if (window.htmx && typeof window.htmx.ajax === 'function') {
      window.htmx.ajax('GET', listUrl, {
        target: '#editorial-drafts',
        select: '#editorial-drafts',
        swap: 'outerMorph transition:true',
      });
    }
  }

  function connect() {
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(`${proto}//${window.location.host}${wsPath}`);

    ws.addEventListener('open', () => {
      setStatus('MAX Live: подключено');
    });

    ws.addEventListener('message', () => {
      refreshDraftList();
    });

    ws.addEventListener('close', () => {
      setStatus('MAX Live: переподключение…');
      clearTimeout(timer);
      timer = setTimeout(connect, 4000);
    });

    ws.addEventListener('error', () => {
      ws.close();
    });
  }

  connect();
})();
