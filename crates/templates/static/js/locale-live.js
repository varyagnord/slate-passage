(() => {
  if (!window.EventSource) return;
  const lang = document.documentElement.lang.split('-')[0];
  const prefix = '/' + lang + '/';
  const path = location.pathname.startsWith(prefix) ? location.pathname.slice(prefix.length-1) : location.pathname;
  if (!document.querySelector('[data-doc-page]') && !/^\/(forum|module|blog|exchange\/tasks|news|catalog)\//.test(path)) return;
  let source, dirty = false, pending = false, timer;
  function refresh() {
    if (!pending || document.hidden || !getSelection()?.isCollapsed || dirty ||
        document.querySelector('dialog[open], :focus:is(input,textarea,[contenteditable])')) return;
    pending = false;
    location.reload();
  }
  function stop() { source?.close(); source = null; }
  function start() {
    if (source || document.hidden || dirty || document.querySelector('[data-private-task]')) return;
    source = new EventSource('/api/v1/locales/watch?' + new URLSearchParams({path, lang}));
    source.onmessage = event => {
      stop();
      if (event.data === 'ready') {
        pending = true;
        clearTimeout(timer);
        timer = setTimeout(refresh, 1800);
      } else start();
    };
    source.onerror = stop;
  }
  document.addEventListener('miro:translation', () => {
    pending = true;
    clearTimeout(timer);
    timer = setTimeout(refresh, 1800);
  });
  document.addEventListener('input', () => { dirty = true; stop(); }, {once:true,capture:true});
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) stop();
    else if (pending) refresh();
    else start();
  });
  document.addEventListener('selectionchange', () => { if(pending) setTimeout(refresh, 200); });
  addEventListener('pagehide',stop);
  addEventListener('pageshow',start);
  start();
})();
