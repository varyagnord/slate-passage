const navigationScript = document.currentScript;

{
  const source = navigationScript?.dataset.searchSrc;
  if (source && document.querySelector('[data-module-search]')) {
    let loading;
    const loadSearch = () => {
      loading ??= import(source).then(() => {
        document.removeEventListener('focusin', prepareSearch);
        document.removeEventListener('pointerdown', prepareSearch);
        document.removeEventListener('keydown', useSearchShortcut);
      }).catch(() => { loading = undefined; });
    };
    function prepareSearch(event) {
      if (event.target.closest?.('[data-module-search]')) loadSearch();
    }
    function useSearchShortcut(event) {
      if (event.key !== '/' || event.defaultPrevented || event.isComposing || event.repeat ||
          event.ctrlKey || event.altKey || event.metaKey || event.shiftKey ||
          event.target.closest('input, textarea, select, [contenteditable], [role="textbox"], dialog[open]')) return;
      const forms = [...document.querySelectorAll('[data-module-search]')];
      const form = forms.find(item => item.getClientRects().length)
        ?? forms.find(item => item.closest('details')?.getClientRects().length);
      if (!form) return;
      event.preventDefault();
      const menu = form.closest('details');
      if (menu) menu.open = true;
      form.elements.q.focus();
      loadSearch();
    }
    document.addEventListener('focusin', prepareSearch);
    document.addEventListener('pointerdown', prepareSearch, {passive: true});
    document.addEventListener('keydown', useSearchShortcut);
    if (document.activeElement?.closest('[data-module-search]')) loadSearch();
  }
}

{
  const source = document.querySelector('[data-card-preview-src]')?.dataset.cardPreviewSrc;
  const hover = matchMedia('(hover: hover) and (pointer: fine) and (prefers-reduced-motion: no-preference)');
  if (source) {
    let loading, latest;
    function preparePreview(event) {
      const picture = event.target.closest?.('[data-card-picture]');
      if (!picture || event.pointerType !== 'mouse' || !hover.matches || navigator.connection?.saveData) return;
      latest = {picture, clientX: event.clientX, clientY: event.clientY};
      loading ??= import(source).then(() => {
        document.removeEventListener('pointerover', preparePreview);
        if (latest.picture.contains(document.elementFromPoint(latest.clientX, latest.clientY)) &&
            latest.picture.matches(':hover')) {
          latest.picture.dispatchEvent(new PointerEvent('pointerenter', {
            pointerType: 'mouse', clientX: latest.clientX, clientY: latest.clientY,
          }));
        }
      }).catch(() => { loading = undefined; });
    }
    document.addEventListener('pointerover', preparePreview, {passive: true});
  }
}

{
  const chat = document.querySelector('[data-chat-src]');
  if (chat) {
    let loading;
    const start = () => {
      loading ??= import(chat.dataset.chatSrc).then(() => {
        observer.disconnect();
        chat.removeEventListener('focusin', start);
      }).catch(() => { loading = undefined; });
    };
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) start();
    }, {rootMargin: '240px 0px'});
    observer.observe(chat);
    chat.addEventListener('focusin', start);
  }
}

{
  const panes = document.querySelector('[data-module-panels]');
  if (panes) {
    function syncModuleTab() {
      const target = document.getElementById(location.hash.slice(1));
      const pane = target?.closest('[data-pane]');
      const current = panes.contains(pane) ? pane : panes.querySelector('[data-default-pane]');
      for (const link of panes.querySelectorAll('[data-module-tab]')) {
        if (link.dataset.moduleTab === current?.dataset.pane) link.setAttribute('aria-current', 'location');
        else link.removeAttribute('aria-current');
      }
    }
    syncModuleTab();
    window.addEventListener('hashchange', syncModuleTab);
  }
}

const menu = document.querySelector('[data-site-menu]');
if (menu) {
  document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && menu.open) {
      menu.open = false;
      menu.querySelector('summary').focus();
    }
  });
  document.addEventListener('click', event => {
    if (menu.open && !menu.contains(event.target)) menu.open = false;
  });
}

for (const disclosure of document.querySelectorAll('details[data-catalog-menu]')) {
  const close = () => { disclosure.open = false; };
  disclosure.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || !disclosure.open) return;
    event.preventDefault();
    event.stopPropagation();
    close();
    disclosure.querySelector('summary').focus();
  });
  document.addEventListener('pointerdown', event => {
    if (disclosure.open && !disclosure.contains(event.target)) close();
  });
  disclosure.addEventListener('focusout', event => {
    if (event.relatedTarget && !disclosure.contains(event.relatedTarget)) close();
  });
}

document.addEventListener('change', event => {
  const panel = event.target.closest('[data-compatibility]');
  if (!panel) return;
  const selected = [...panel.querySelectorAll('select')].flatMap(select => [...select.selectedOptions])
    .filter(option => option.value);
  const output = panel.querySelector('[data-compatibility-result]');
  output.textContent = selected.length === 0 ? '' :
    selected.every(option => option.dataset.supported === 'true') ? output.dataset.supported : output.dataset.unlisted;
});

// Only sample public pages. No cookies, referer, URLs, session IDs or search terms.
{
  const script = navigationScript;
  const page = script?.dataset.vitalsPage;
  if (page && navigator.doNotTrack !== '1' && !navigator.globalPrivacyControl && Math.random() < 0.05) {
    const device = matchMedia('(max-width: 767px)').matches ? 'mobile' : 'desktop';
    const report = ({name, value}) => {
      const sample = {page, device, metric: name, value: Math.round(value * (name === 'CLS' ? 1000 : 1))};
      fetch('/api/v1/vitals', {method: 'POST', credentials: 'omit', keepalive: true,
        referrerPolicy: 'no-referrer', headers: {'Content-Type':'application/json'},
        body: JSON.stringify(sample)}).catch(() => {});
    };
    import(script.dataset.vitalsSrc).then(({onLCP, onINP, onCLS}) => {
      onLCP(report); onINP(report); onCLS(report);
    }).catch(() => {});
  }
}

// Let the first render settle before any optional analytics request.
{
  const path = navigationScript?.dataset.analyticsSrc;
  const permitted = document.cookie.split(/;\s*/).includes('miro_metrics_choice=yes-1');
  const privacyAllowed = navigator.doNotTrack !== '1' && !navigator.globalPrivacyControl;
  const clickId = new URLSearchParams(location.search).get('yclid');
  if (path && privacyAllowed && /^\d{1,32}$/.test(clickId ?? '')) {
    if (permitted) {
      // Preserve a fast click-through independently of the optional vendor script.
      const body = new Blob([JSON.stringify({yclid: clickId})], {type: 'application/json'});
      if (!navigator.sendBeacon?.('/api/v1/promotion/attribution', body)) {
        fetch('/api/v1/promotion/attribution', {method: 'POST', body, keepalive: true,
          referrerPolicy: 'no-referrer'}).catch(() => {});
      }
    } else {
      document.querySelectorAll('form[action="/api/v1/promotion/choice"]').forEach(form => {
        form.addEventListener('submit', event => {
          if (!['yes', 'replay'].includes(event.submitter?.value)) return;
          const input = document.createElement('input');
          input.type = 'hidden';
          input.name = 'yclid';
          input.value = clickId;
          form.append(input);
        });
      });
    }
  }
  if (path && permitted && privacyAllowed) {
    const start = () => setTimeout(() => {
      const idle = window.requestIdleCallback || (callback => setTimeout(callback, 0));
      idle(() => import(path).then(({startAnalytics}) => startAnalytics()).catch(() => {}));
    }, 1500);
    if (document.readyState === 'complete') start();
    else window.addEventListener('load', start, {once: true});
  }
}
