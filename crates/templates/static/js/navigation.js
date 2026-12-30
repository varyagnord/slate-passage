const navigationScript = document.currentScript;

// Native view transitions cover same-origin navigation. For the other site,
// keep the header still and let the browser start navigation immediately.
function setupSiteTransition() {
  const configured = navigationScript?.dataset.peer;
  if (!configured || !URL.canParse?.(configured)) return;
  const peer = new URL(configured);
  if (!/^https?:$/.test(peer.protocol) || peer.origin === location.origin) return;
  // Never animate the outgoing document or move content that is already visible.
  const nav = performance.getEntriesByType('navigation')[0];
  if (nav?.type === 'navigate' && !document.prerendering && !location.hash &&
      document.referrer && new URL(document.referrer).origin === peer.origin &&
      window.PerformanceObserver?.supportedEntryTypes?.includes('paint') &&
      !performance.getEntriesByName('first-contentful-paint', 'paint').length &&
      matchMedia('(prefers-reduced-motion: no-preference)').matches) {
    const main = document.querySelector('body > main');
    const entry = main?.animate?.([{translate:'0 3px'}, {translate:'0 0'}], {
      id:'site-enter', duration:150, easing:'ease-out'
    });
    if (entry) window.addEventListener('pagehide', () => entry.cancel(), {once:true});
  }

  function peerLink(target) {
    const link = target.closest?.('a[href]');
    if (!link || link.origin !== peer.origin || link.hasAttribute('download') ||
        (link.target && link.target !== '_self')) return null;
    return link;
  }
  const connection = navigator.connection;
  if (connection?.saveData || /2g$/.test(connection?.effectiveType)) return;
  function hint(rel, href) {
    const link = document.createElement('link');
    link.rel = rel;
    link.href = href;
    link.fetchPriority = 'low';
    document.head.append(link);
  }
  hint('preconnect', peer.origin);
  const warmed = new Set();
  const sections = new Set(['docs','catalog','forum','authors','blog','news','exchange']);
  let timer;
  function prepare(event) {
    const a = peerLink(event.target);
    if (!a || !a.closest('body > header') || !sections.has(a.dataset.navSection) ||
        a.search || a.hash || warmed.size >= 2 || warmed.has(a.href)) return;
    const url = a.href;
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (document.visibilityState !== 'visible' ||
          (!a.matches(':hover') && !a.matches(':focus-visible'))) return;
      warmed.add(url);
      hint('prefetch', url);
    }, 110);
  }
  document.addEventListener('pointerover', prepare, {passive:true});
  document.addEventListener('focusin', prepare);
}
setupSiteTransition();


{
  const source = navigationScript?.dataset.searchSrc;
  if (source && document.querySelector('[data-module-search]')) {
    let loading;
    const closeHeaderDisclosures = () => {
      for (const el of document.querySelectorAll('details[data-catalog-menu][open], details[data-account-menu][open], details[data-site-menu][open]')) {
        el.open = false;
      }
    };
    const loadSearch = () => {
      loading ??= import(source).then(() => {
        document.removeEventListener('focusin', prepareSearch);
        document.removeEventListener('pointerdown', prepareSearch);
      }).catch(() => { loading = undefined; });
    };
    const openSearchPalette = () => {
      const palette = document.querySelector('dialog[data-search-palette]');
      if (!palette) return false;
      closeHeaderDisclosures();
      loadSearch();
      if (!palette.open) palette.showModal();
      const input = palette.querySelector('input[name="q"]');
      if (input) {
        input.focus();
        input.select();
      }
      return true;
    };
    document.addEventListener('click', (event) => {
      if (event.target.closest?.('[data-search-open]')) {
        event.preventDefault();
        openSearchPalette();
        return;
      }
      const closeBtn = event.target.closest?.('[data-search-palette-close]');
      if (closeBtn) {
        closeBtn.closest('dialog[data-search-palette]')?.close();
        return;
      }
      const palette = event.target.matches?.('dialog[data-search-palette]') ? event.target : null;
      if (palette) palette.close();
    });
    function prepareSearch(event) {
      if (event.target.closest?.('[data-module-search], [data-search-open]')) loadSearch();
    }
    function useSearchShortcut(event) {
      const isCmdK = (event.metaKey || event.ctrlKey) && !event.altKey && (event.code === 'KeyK' || event.key.toLowerCase() === 'k');
      const isSlash = !event.ctrlKey && !event.altKey && !event.metaKey && (
        (event.code === 'Slash' && !event.shiftKey) || event.key === '/'
      );
      if ((!isSlash && !isCmdK) || event.defaultPrevented || event.isComposing || event.repeat) return;
      const target = event.target instanceof Element ? event.target : null;
      if (isSlash && target?.closest('input, textarea, select, [contenteditable], [role="textbox"], dialog[open]')) return;
      if (openSearchPalette()) {
        event.preventDefault();
        return;
      }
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

// Some keyboards resize only the visual viewport. Keep panels above them,
// without overriding the user's native page zoom or tracking ordinary scrolling.
{
  const viewport = window.visualViewport;
  if (viewport) {
    const root = document.documentElement;
    let pending = false;
    const sync = () => {
      pending = false;
      const keyboard = viewport.scale === 1 && innerHeight - viewport.height > 80;
      if (keyboard) {
        root.style.setProperty('--usable-height', viewport.height + 'px');
        root.style.setProperty('--usable-top', viewport.offsetTop + 'px');
      } else {
        root.style.removeProperty('--usable-height');
        root.style.removeProperty('--usable-top');
      }
    };
    const update = () => {
      if (pending) return;
      pending = true;
      requestAnimationFrame(sync);
    };
    viewport.addEventListener('resize', update);
    viewport.addEventListener('scroll', () => {
      if (innerHeight - viewport.height > 80 && viewport.scale === 1) update();
    });
    sync();
  }
}

{
  const chat = document.querySelector('[data-chat-src]');
  if (chat) {
    let loading;
    const dock = chat.closest('[data-chat-dock]');
    const start = () => {
      loading ??= import(chat.dataset.chatSrc).then(() => {
        observer?.disconnect();
        chat.removeEventListener('focusin', start);
      }).catch(() => { loading = undefined; });
    };
    let observer;
    if (dock) {
      dock.addEventListener('toggle', () => {
        if (dock.open) start();
      });
      const dismissChat = event => {
        if (dock.open && !dock.contains(event.target) && !document.querySelector('dialog[open]')) {
          dock.open = false;
        }
      };
      document.addEventListener('pointerdown', dismissChat);
      document.addEventListener('focusin', dismissChat);
      dock.addEventListener('keydown', event => {
        if (event.defaultPrevented || event.key !== 'Escape' || !dock.open) return;
        event.preventDefault();
        dock.open = false;
        dock.querySelector('summary')?.focus();
      });
      if (dock.open) {
        start();
      } else {
        const idle = window.requestIdleCallback || (cb => setTimeout(cb, 0));
        const scheduleClosedWatch = () => {
          if (document.hidden || dock.open || navigator.connection?.saveData) return;
          setTimeout(() => {
            if (!document.hidden) idle(start, {timeout: 2000});
          }, 1800);
        };
        if (document.readyState === 'complete') scheduleClosedWatch();
        else window.addEventListener('load', scheduleClosedWatch, {once: true});
      }
    } else {
      observer = new IntersectionObserver(entries => {
        if (entries.some(entry => entry.isIntersecting)) start();
      }, {rootMargin: '240px 0px'});
      observer.observe(chat);
      chat.addEventListener('focusin', start);
    }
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
const accountMenu = document.querySelector('details[data-account-menu]');
if (menu) {
  menu.addEventListener('toggle', () => {
    if (menu.open && accountMenu?.open) accountMenu.open = false;
  });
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

for (const disclosure of document.querySelectorAll('details[data-catalog-menu], details[data-account-menu]')) {
  const close = () => { disclosure.open = false; };
  if (disclosure === accountMenu && menu) {
    disclosure.addEventListener('toggle', () => {
      if (disclosure.open && menu.open) menu.open = false;
    });
  }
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
  disclosure.addEventListener('click', event => {
    if (event.target instanceof Element && event.target.closest('.catalog-nav-panel a[href]')) close();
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

// Never run telemetry, analytics, or consent banners during Speculation Rules prerendering.
const whenActivated = fn => {
  if (document.prerendering) {
    document.addEventListener('prerenderingchange', fn, {once: true});
  } else {
    fn();
  }
};

// Only sample public pages. No cookies, referer, URLs, session IDs or search terms.
whenActivated(() => {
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
});

// Let the first render settle before any optional analytics request or consent prompt.
whenActivated(() => {
  const path = navigationScript?.dataset.analyticsSrc;
  const privacyAllowed = navigator.doNotTrack !== '1' && !navigator.globalPrivacyControl;
  const UTM_KEYS = ['utm_source', 'utm_medium', 'utm_campaign', 'utm_content', 'utm_term'];

  const readCookieChoice = () => {
    const cookies = document.cookie.split(/;\s*/);
    if (cookies.includes('miro_metrics_choice=yes-1')) return 'yes';
    if (cookies.includes('miro_metrics_choice=no-1')) return 'no';
    return '';
  };

  // Only an allow-listed subject leaves the browser. Do not send query text or the referrer.
  const editorialSignal = (kind,subject,target) => {
    if (!privacyAllowed || readCookieChoice() !== 'yes') return;
    fetch('/api/v1/editorial/signal',{method:'POST',keepalive:true,referrerPolicy:'no-referrer',
      headers:{'Content-Type':'application/json'},body:JSON.stringify({kind,subject,target})}).catch(()=>{});
  };
  function searchTopic(value) {
      const rules={payment:/оплат|плат[её]ж|эквайр|сбп|payment/i,cache:/кеш|кэш|cache/i,
        delivery:/достав|shipping/i,login:/авторизац|вход|login/i,notification:/уведомлен|notification/i,
        image:/avif|изображен|webp/i,php:/php/i,seo:/индексац|seo/i,install:/установ|install/i};
      const found=Object.keys(rules).find(key=>rules[key].test(value));
      return found;
  }
  if (privacyAllowed) {
    // Only the allowlisted topic leaves the browser, never the query.
    const emptyResult = document.querySelector('[data-growth-miss]');
    if (emptyResult && readCookieChoice() === 'yes') {
      const topic = searchTopic(document.querySelector('#catalog-results input[name=q]')?.value || '');
      if (topic) editorialSignal('search','miss.'+topic);
    }
    document.addEventListener('submit', event=>{
      if (event.defaultPrevented || readCookieChoice() !== 'yes') return;
      const field=event.target.querySelector('input[type="search"][name="q"]');
      if (!field) return;
      const found = searchTopic(field.value);
      if(found) editorialSignal('search',found);
    });
  }
  let viewed=false;
  function trackArticle(){
    if (viewed || !privacyAllowed || readCookieChoice()!=='yes') return;
    const slug=location.pathname.match(/^\/(?:[a-z]{2}(?:-[a-z]{2})?\/)?blog\/([a-z0-9-]+)\/?$/i)?.[1];
    const article=document.querySelector('article .article-prose');
    if (!slug || !article) return;
    viewed=true;
    editorialSignal('view',slug);
    let clicked=false;
    document.addEventListener('click',e=>{
      const a=e.target.closest?.('a[href]');
      if (!clicked && a && (article.contains(a)||a.closest('#blog-related-modules')) && a.origin===location.origin && /\/module\/[a-z0-9-]+\/?$/i.test(a.pathname)){
        clicked=true;
        editorialSignal('module',slug,a.pathname.split('/').filter(Boolean).pop());
      }
    });
    if ('IntersectionObserver' in window && article.lastElementChild) {
      const observer=new IntersectionObserver(entries=>{
        if(entries.some(entry=>entry.isIntersecting)){
          observer.disconnect();
          editorialSignal('end',slug);
        }
      },{rootMargin:'0px 0px -5% 0px'});
      const end=document.createElement('span');
      end.setAttribute('aria-hidden','true');
      end.className='block h-px';
      article.append(end);
      observer.observe(end);
    }
  }
  trackArticle();
  const collectAttribution = () => {
    let saved = {};
    try {
      const raw = sessionStorage.getItem('miro-attrib');
      if (raw) saved = JSON.parse(raw) || {};
    } catch { /* Storage disabled. */ }

    const query = new URLSearchParams(location.search);
    let updated = false;
    const clickId = query.get('yclid');
    if (/^\d{1,32}$/.test(clickId ?? '')) {
      saved.yclid = clickId;
      updated = true;
    }
    for (const key of UTM_KEYS) {
      const val = query.get(key);
      if (/^[A-Za-z0-9._-]{1,80}$/.test(val ?? '')) {
        saved[key] = val;
        updated = true;
      }
    }
    if (!saved.landing_path && location.pathname.startsWith('/') && location.pathname.length <= 160) {
      saved.landing_path = location.pathname;
      updated = true;
    }
    if (updated) {
      try { sessionStorage.setItem('miro-attrib', JSON.stringify(saved)); } catch {}
    }
    return {saved, hasNewParams: updated && (Boolean(clickId) || UTM_KEYS.some(k => query.has(k)))};
  };

  const appendAttribInputs = (form, saved) => {
    for (const key of ['yclid', ...UTM_KEYS, 'landing_path']) {
      const value = saved[key];
      if (!value || form.elements.namedItem(key)) continue;
      const input = document.createElement('input');
      input.type = 'hidden';
      input.name = key;
      input.value = value;
      form.append(input);
    }
  };

  if (path && privacyAllowed) {
    const {saved, hasNewParams} = collectAttribution();
    let analyticsBooted = false;
    const bootAnalytics = () => {
      if (analyticsBooted) return;
      analyticsBooted = true;
      import(path).then(({startAnalytics}) => startAnalytics()).catch(() => { analyticsBooted = false; });
    };

    const scheduleAnalytics = (immediate = false) => {
      const idle = window.requestIdleCallback || (cb => setTimeout(cb, 0));
      const highIntent = immediate || Boolean(saved.yclid) || Boolean(document.querySelector('[data-module-detail]'));
      const run = () => {
        if (highIntent) {
          // Wait until first paint/load settles, then boot promptly so ClientId is captured before checkout.
          idle(bootAnalytics, {timeout: 250});
          return;
        }
        // Organic visits: never compete with initial render; boot on first interaction or idle fallback.
        const onInteract = () => {
          cleanup();
          idle(bootAnalytics, {timeout: 200});
        };
        const cleanup = () => {
          window.removeEventListener('pointerdown', onInteract);
          window.removeEventListener('keydown', onInteract);
          window.removeEventListener('scroll', onInteract);
          clearTimeout(fallbackTimer);
        };
        window.addEventListener('pointerdown', onInteract, {once: true, passive: true});
        window.addEventListener('keydown', onInteract, {once: true, passive: true});
        window.addEventListener('scroll', onInteract, {once: true, passive: true});
        const fallbackTimer = setTimeout(() => {
          cleanup();
          idle(bootAnalytics, {timeout: 300});
        }, 1200);
      };
      if (document.readyState === 'complete') run();
      else window.addEventListener('load', run, {once: true});
    };

    const choice = readCookieChoice();
    if (choice === 'yes') {
      if (hasNewParams) {
        const body = new Blob([JSON.stringify(saved)], {type: 'application/json'});
        if (!navigator.sendBeacon?.('/api/v1/promotion/attribution', body)) {
          fetch('/api/v1/promotion/attribution', {
            method: 'POST', body, keepalive: true, referrerPolicy: 'no-referrer',
          }).catch(() => {});
        }
      }
      scheduleAnalytics(false);
    } else {
      // Attach stashed attribution params to footer & banner consent forms.
      document.querySelectorAll('form[action="/api/v1/promotion/choice"]').forEach(form => {
        form.addEventListener('submit', event => {
          if (['yes', 'replay'].includes(event.submitter?.value)) appendAttribInputs(form, saved);
        });
      });

      const bar = document.querySelector('[data-consent-bar]');
      if (!choice && bar) {
        // WebKit can leave the keyboard focus under a fixed bar despite scroll-padding.
        const keepFocusVisible = () => {
          const field = document.activeElement;
          if (!field?.matches('main :focus-visible, footer :focus-visible') ||
              field.closest('dialog, [popover]') || bar.hidden || !matchMedia('(min-width:901px)').matches) return;
          const rect = field.getBoundingClientRect(), panel = bar.getBoundingClientRect();
          if (rect.left < panel.right && rect.right > panel.left &&
              rect.bottom > panel.top && rect.top < panel.bottom) {
            window.scrollBy({top:rect.bottom - panel.top + 12, behavior:'instant'});
          }
        };
        document.addEventListener('focusin', keepFocusVisible);
        const revealBar = () => requestAnimationFrame(() => {
          bar.hidden = false;
          keepFocusVisible();
        });
        if (document.readyState === 'complete') setTimeout(revealBar, 350);
        else window.addEventListener('load', () => setTimeout(revealBar, 350), {once: true});

        const barForm = bar.querySelector('[data-consent-form]');
        barForm?.addEventListener('submit', async event => {
          event.preventDefault();
          const value = event.submitter?.value;
          if (!['yes', 'replay', 'no'].includes(value)) return;
          const params = new URLSearchParams();
          params.set('analytics', value);
          params.set('back', barForm.elements.back?.value || location.pathname);
          if (value !== 'no') {
            for (const key of ['yclid', ...UTM_KEYS, 'landing_path']) {
              if (saved[key]) params.set(key, saved[key]);
            }
          }
          bar.hidden = true;
          try {
            const res = await fetch('/api/v1/promotion/choice', {
              method: 'POST',
              headers: {
                'Content-Type': 'application/x-www-form-urlencoded',
                'X-Requested-With': 'fetch',
              },
              body: params.toString(),
            });
            if (!res.ok) bar.hidden = false;
            else {
              document.removeEventListener('focusin', keepFocusVisible);
              if (value !== 'no') { trackArticle(); scheduleAnalytics(true); }
            }
          } catch {
            // Keep the choice available for a retry.
            bar.hidden = false;
          }
        });
      }
    }
  }
});

if (location.hash === '#chat-transfer') {
  try {
    const draft = JSON.parse(sessionStorage.getItem('chat-transfer'));
    sessionStorage.removeItem('chat-transfer');
    if (draft && draft.url === location.pathname && Date.now()-draft.at < 120000) {
      const field = document.querySelector('textarea[name="summary"], textarea[name="body"]');
      const title = field?.form?.querySelector('input[name="title"]');
      if (title && !title.value && !field.value.trim()) {
        title.value = draft.body.split('\n')[0].slice(0,110);
        field.value = draft.body;
        field.dispatchEvent(new Event('input',{bubbles:true}));
      }
    }
  } catch {}
}
