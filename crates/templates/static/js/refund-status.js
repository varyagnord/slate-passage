// Refresh only the read-only status panel. Never replay a form submission.
(() => {
  let busy = false;
  async function refresh() {
    const panel = document.querySelector('#refund-status[data-tracking="true"]');
    if (!panel || busy || document.hidden || panel.contains(document.activeElement)
        || panel.querySelector('form[method="post"]')) return;
    const url = new URL(location.href);
    if (url.pathname !== '/admin/payments/refunds' || url.searchParams.get('order') !== panel.dataset.order) return;
    busy = true;
    try {
      const response = await fetch(url, {cache:'no-store', redirect:'error', headers:{'HX-Request':'true','HX-Target':'refund-status'}, signal:AbortSignal.timeout(10000)});
      if (!response.ok) return;
      const doc = new DOMParser().parseFromString(await response.text(), 'text/html');
      const next = doc.querySelector('#refund-status');
      if (!document.hidden && panel.isConnected && next?.dataset.order === panel.dataset.order &&
          !panel.contains(document.activeElement) && location.href === url.href) panel.replaceWith(next);
    } catch { /* Leave the last known state and manual refresh available. */ }
    finally { busy = false; }
  }
  setInterval(refresh, 15000);
  document.addEventListener('visibilitychange', refresh);
})();
