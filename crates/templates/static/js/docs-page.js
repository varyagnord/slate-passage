(() => {
  if (window.__miroDocsPageBound) return;
  window.__miroDocsPageBound = true;

  const desktop = matchMedia('(min-width: 64rem)');
  let bundle;

  function syncNav(guide) {
    const chapters = guide?.querySelector('.docs-mobile-nav');
    if (!chapters) return;
    chapters.open = desktop.matches;
    const summary = chapters.querySelector('summary');
    if (summary) {
      summary.hidden = desktop.matches;
      summary.classList.toggle('lg:hidden', desktop.matches);
    }
  }

  function addCopyButtons(root) {
    if (!root) return;
    const grammar = document.querySelector('[data-doc-grammar]')?.dataset.docGrammar;
    const blocks = root.querySelectorAll('pre > code[class*="language-"]:not([data-highlighted])');
    if (grammar && blocks.length) {
      bundle ??= import(grammar);
      bundle.then(({highlight}) => blocks.forEach(el => {
        if (el.isConnected && !el.dataset.highlighted) highlight(el);
      })).catch(() => { bundle = undefined; });
    }
    if (!navigator.clipboard?.writeText) return;
    for (const code of root.querySelectorAll('pre:not([data-copy-ready]) > code')) {
      code.parentElement.dataset.copyReady = '';
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'mw-copy-code';
      button.textContent = 'Копировать код';
      button.addEventListener('click', async () => {
        try {
          await navigator.clipboard.writeText(code.textContent);
          button.textContent = 'Скопировано';
        } catch {
          button.textContent = 'Не удалось скопировать';
        }
      });
      code.parentElement.append(button);
    }
  }

  function buildFallbackToc(guide) {
    const toc = guide.querySelector('[data-doc-toc]');
    const list = toc?.querySelector('ul');
    if (!toc || !list) return;
    if (!list.children.length) {
      const headings = guide.querySelectorAll('[data-doc-content] h2, [data-doc-content] h3');
      const used = new Set([...document.querySelectorAll('[id]')].map(element => element.id));
      for (const heading of headings) {
        if (!heading.id) {
          const stem = heading.textContent.toLowerCase().trim().replace(/[^\p{L}\p{N}]+/gu, '-').replace(/^-|-$/g, '') || 'раздел';
          let id = stem;
          for (let suffix = 2; used.has(id); suffix++) id = stem + '-' + suffix;
          heading.id = id;
          used.add(id);
        }
        const item = document.createElement('li');
        if (heading.localName === 'h3') item.className = 'ps-3';
        const link = document.createElement('a');
        link.className = 'inline-flex min-h-11 items-center text-sm text-(--muted) hover:text-(--accent) hover:underline';
        link.href = '#' + encodeURIComponent(heading.id);
        link.textContent = heading.textContent;
        item.append(link);
        list.append(item);
      }
      toc.hidden = !headings.length;
    }
  }

  function syncBreadcrumbs(guide) {
    const title = guide?.dataset.activeTitle || guide?.querySelector('h1')?.textContent?.trim();
    if (!title) return;
    const current = document.querySelector('ol[itemtype="https://schema.org/BreadcrumbList"] [aria-current="page"]');
    if (current && current.textContent?.trim() !== title) {
      current.textContent = title;
    }
  }

  function initDocPage(afterSwap = false) {
    const guide = document.querySelector('[data-doc-page]');
    if (!guide) return;
    syncNav(guide);
    syncBreadcrumbs(guide);
    buildFallbackToc(guide);
    addCopyButtons(guide.querySelector('[data-doc-content]'));
    window.__miroDocLightbox?.enhance(guide);
    const answer = guide.querySelector('[data-answer]');
    if (answer && !answer.dataset.copyObserved) {
      answer.dataset.copyObserved = '1';
      new MutationObserver(() => addCopyButtons(answer)).observe(answer, {childList: true});
    }
    if (location.hash) {
      try { document.getElementById(decodeURIComponent(location.hash.slice(1)))?.scrollIntoView(); } catch {}
    } else if (afterSwap && window.scrollY > 180) {
      const top = guide.getBoundingClientRect().top + window.scrollY - 24;
      window.scrollTo({top: Math.max(0, top), behavior: 'auto'});
    }
  }

  desktop.addEventListener('change', () => syncNav(document.querySelector('[data-doc-page]')));
  document.addEventListener('htmx:after:swap', (ev) => {
    const target = ev.detail?.target;
    if (!target || target.id === 'doc-page-shell' || target.closest?.('[data-doc-page]') || target.querySelector?.('[data-doc-page]')) {
      initDocPage(true);
    }
  });
  document.addEventListener('htmx:after:settle', () => syncNav(document.querySelector('[data-doc-page]')));
  document.addEventListener('htmx:history:restore', () => initDocPage(false));
  window.addEventListener('pageshow', () => syncNav(document.querySelector('[data-doc-page]')));

  initDocPage(false);
})();
