const guide = document.querySelector('[data-doc-page]');
if (guide) {
  const chapters = guide.querySelector('.docs-mobile-nav');
  const desktop = matchMedia('(min-width: 64rem)');
  function sync() {
    chapters.open = desktop.matches;
    chapters.querySelector('summary').classList.toggle('lg:hidden', desktop.matches);
  }
  sync();
  desktop.addEventListener('change', sync);

  const toc = guide.querySelector('[data-doc-toc]');
  const list = toc.querySelector('ul');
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
  if (location.hash) {
    try { document.getElementById(decodeURIComponent(location.hash.slice(1)))?.scrollIntoView(); } catch {}
  }

  const grammar=document.querySelector('[data-doc-grammar]')?.dataset.docGrammar;
  let bundle;
  function addCopyButtons(root) {
    if(!root)return;
    const blocks=root.querySelectorAll('pre > code[class*="language-"]:not([data-highlighted])');
    if(grammar && blocks.length){
      bundle ??= import(grammar);
      bundle.then(({highlight})=>blocks.forEach(el=>{
        if(el.isConnected && !el.dataset.highlighted)highlight(el)
      })).catch(()=>{bundle=undefined});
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
  addCopyButtons(guide.querySelector('[data-doc-content]'));
  const answer = guide.querySelector('[data-answer]');
  if (answer) new MutationObserver(() => addCopyButtons(answer)).observe(answer, {childList: true});
}
