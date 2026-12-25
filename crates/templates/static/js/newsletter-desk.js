(() => {
  const root = document.querySelector('[data-newsletter-root]');
  if (!root) return;

  const sseUrl = root.dataset.sseUrl || '/admin/newsletter/stream';
  const liveUrl = root.dataset.liveUrl || '/admin/newsletter?partial=live';
  const toastEl = document.getElementById('nl-toast');
  let refreshTimer = null;

  function showToast(text) {
    if (!toastEl || !text) return;
    toastEl.textContent = text;
    window.clearTimeout(toastEl._hideTimer);
    toastEl._hideTimer = window.setTimeout(() => {
      toastEl.textContent = '';
    }, 4500);
  }

  document.body.addEventListener('newsletterToast', (event) => {
    const msg = event.detail?.value ?? event.detail;
    if (typeof msg === 'string' && msg.trim()) {
      showToast(msg);
    }
  });

  function refreshLiveRegion() {
    window.clearTimeout(refreshTimer);
    refreshTimer = window.setTimeout(() => {
      const target = document.getElementById('nl-live-region');
      if (!target) return;
      if (window.htmx && typeof window.htmx.ajax === 'function') {
        window.htmx.ajax('GET', liveUrl, {
          target: '#nl-live-region',
          swap: 'outerMorph',
        });
      }
    }, 250);
  }

  if (typeof window.EventSource === 'function') {
    const es = new EventSource(sseUrl, { withCredentials: true });
    es.addEventListener('newsletter', refreshLiveRegion);
    window.addEventListener('beforeunload', () => es.close());
  }
})();
