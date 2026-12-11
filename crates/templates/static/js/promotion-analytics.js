export async function startAnalytics() {
  const response = await fetch('/api/v1/promotion/config', {referrerPolicy: 'no-referrer'});
  if (!response.ok) return;
  const {counter, replay} = await response.json();
  if (!Number.isSafeInteger(counter) || counter <= 0) return;

  const canonical = document.querySelector('link[rel=canonical]')?.href;
  if (!canonical) return;
  const url = new URL(canonical);
  if (url.origin !== location.origin) return;
  url.search = '';
  url.hash = '';
  const query = new URLSearchParams(location.search);
  const yclid = query.get('yclid');
  const adClick = /^\d{1,32}$/.test(yclid ?? '') ? yclid : undefined;
  if (adClick) url.searchParams.set('yclid', adClick);
  for (const key of ['utm_source', 'utm_medium', 'utm_campaign']) {
    const value = query.get(key);
    if (/^[A-Za-z0-9._-]{1,80}$/.test(value ?? '')) url.searchParams.set(key, value);
  }

  const capture = client => fetch('/api/v1/promotion/attribution', {
    method: 'POST', keepalive: true, referrerPolicy: 'no-referrer',
    headers: {'Content-Type': 'application/json'}, body: JSON.stringify({client})
  }).catch(() => {});

  let webvisor = false;
  const replayQuerySafe = [...query.keys()].every(key => ['yclid', 'utm_source', 'utm_medium', 'utm_campaign', 'utm_content', 'utm_term'].includes(key));
  if (replay && replayQuerySafe && document.body.hasAttribute('data-public-replay') &&
      /^(?:\/[a-z]{2}(?:-[a-z]{2})?)?\/(?:catalog|module\/[a-z0-9-]+)\/?$/i.test(url.pathname)) {
    try {
      // Keep assignment stable within one advertising visit and avoid recording organic sessions.
      if (adClick) {
        const bucket = Array.from(adClick).reduce((hash, digit) => (Math.imul(hash, 31) + Number(digit)) >>> 0, 0);
        sessionStorage.setItem('miro-replay', bucket % 10 === 0 ? 'yes' : 'no');
      }
      webvisor = sessionStorage.getItem('miro-replay') === 'yes';
    } catch { /* Storage restrictions leave replay off. */ }
  }

  const ym = window.ym ||= function () { (ym.a ||= []).push(arguments); };
  ym.l ||= Date.now();
  const data = window.marketEcommerce ||= [];
  const script = document.createElement('script');
  script.src = 'https://mc.yandex.ru/metrika/tag.js';
  script.async = true;
  script.referrerPolicy = 'origin';
  document.head.append(script);
  ym(counter, 'init', {defer: true, disableYtm: true, clickmap: false,
    webvisor, trackLinks: false, trackHash: false, accurateTrackBounce: false, ecommerce: 'marketEcommerce'});
  const referer = document.referrer ? new URL(document.referrer).origin : '';
  ym(counter, 'hit', url.href, {referer});
  ym(counter, 'getClientID', capture);

  const detail = document.querySelector('[data-module-detail][itemid]');
  if (detail) {
    const id = detail.getAttribute('itemid').split('#software-')[1];
    const name = detail.querySelector('h1')?.textContent?.trim();
    if (id && name) data.push({ecommerce: {currencyCode: 'RUB', detail: {products: [{id, name}]}}});
    ym(counter, 'reachGoal', 'market_detail');
  }
  document.addEventListener('click', event => {
    if (event.target instanceof Element && event.target.closest('[data-promotion-documentation]')) {
      ym(counter, 'reachGoal', 'market_documentation');
    }
  });
}
