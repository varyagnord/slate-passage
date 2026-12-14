const UTM_KEYS = ['utm_source', 'utm_medium', 'utm_campaign', 'utm_content', 'utm_term'];

function readStoredAttribution() {
  try {
    const raw = sessionStorage.getItem('miro-attrib');
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {};
  }
}

export async function startAnalytics() {
  if (document.prerendering) {
    document.addEventListener('prerenderingchange', () => { startAnalytics(); }, {once: true});
    return;
  }
  if (window.__miroAnalyticsStarted) return;
  window.__miroAnalyticsStarted = true;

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

  const stored = readStoredAttribution();
  const query = new URLSearchParams(location.search);
  const rawYclid = query.get('yclid') || stored.yclid;
  const adClick = /^\d{1,32}$/.test(rawYclid ?? '') ? rawYclid : undefined;
  if (adClick) url.searchParams.set('yclid', adClick);

  const utms = {};
  for (const key of UTM_KEYS) {
    const value = query.get(key) || stored[key];
    if (/^[A-Za-z0-9._-]{1,80}$/.test(value ?? '')) {
      url.searchParams.set(key, value);
      utms[key] = value;
    }
  }

  const capture = client => {
    if (!/^\d{1,32}$/.test(String(client ?? ''))) return;
    const payload = {client: String(client), ...utms};
    if (adClick) payload.yclid = adClick;
    if (typeof stored.landing_path === 'string' && stored.landing_path.startsWith('/')) {
      payload.landing_path = stored.landing_path;
    }
    const fingerprint = JSON.stringify(payload);
    try {
      if (sessionStorage.getItem('miro-attrib-sent') === fingerprint) return;
      sessionStorage.setItem('miro-attrib-sent', fingerprint);
    } catch { /* Storage restrictions simply allow sending once per page. */ }

    const body = new Blob([fingerprint], {type: 'application/json'});
    if (!navigator.sendBeacon?.('/api/v1/promotion/attribution', body)) {
      fetch('/api/v1/promotion/attribution', {
        method: 'POST', keepalive: true, referrerPolicy: 'no-referrer',
        headers: {'Content-Type': 'application/json'}, body: fingerprint,
      }).catch(() => {});
    }
  };

  let webvisor = false;
  const replayQuerySafe = [...query.keys()].every(key => key === 'yclid' || UTM_KEYS.includes(key));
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
  if (!document.querySelector('script[src="https://mc.yandex.ru/metrika/tag.js"]')) {
    const script = document.createElement('script');
    script.src = 'https://mc.yandex.ru/metrika/tag.js';
    script.async = true;
    script.referrerPolicy = 'origin';
    document.head.append(script);
  }
  ym(counter, 'init', {defer: true, disableYtm: true, clickmap: false,
    webvisor, trackLinks: false, trackHash: false, accurateTrackBounce: false, ecommerce: 'marketEcommerce'});
  const referer = document.referrer ? new URL(document.referrer).origin : '';
  ym(counter, 'hit', url.href, {referer});
  ym(counter, 'getClientID', capture);

  const detail = document.querySelector('[data-module-detail]');
  if (detail) {
    const id = detail.dataset.moduleId || detail.getAttribute('itemid')?.split('#software-')[1];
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
