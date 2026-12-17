const engine = document.querySelector('[data-forum-grammar]')?.dataset.forumGrammar;
const codeSelector = 'pre > code[class*="language-"]:not([data-highlighted])';
let bundle;

async function paint(root) {
  const blocks = root.querySelectorAll(codeSelector);
  if (blocks.length && engine) {
    try {
      bundle ??= import(engine);
      const { highlight } = await bundle;
      for (const code of blocks) {
        if (code.isConnected && !code.dataset.highlighted) highlight(code);
      }
    } catch {
      bundle = undefined;
    }
  }
  attachCopyButtons(root);
}

function attachCopyButtons(root) {
  for (const pre of root.querySelectorAll('.forum-body pre:not([data-copy-wired])')) {
    pre.dataset.copyWired = '1';
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'forum-copy-code';
    btn.textContent = 'Копировать';
    btn.addEventListener('click', async () => {
      const text = pre.querySelector('code')?.textContent ?? pre.textContent ?? '';
      try {
        await navigator.clipboard.writeText(text);
        btn.textContent = 'Скопировано ✓';
        setTimeout(() => { btn.textContent = 'Копировать'; }, 1600);
      } catch {
        btn.textContent = 'Недоступно';
      }
    });
    pre.appendChild(btn);
  }
}

function setReplyQuote(postId, author, excerpt) {
  const form = document.querySelector('[data-forum-reply-form]');
  if (!form) return;
  const parentInput = form.querySelector('[data-reply-parent-input]');
  const quoteInput = form.querySelector('[data-reply-quote-input]');
  const draftBox = form.querySelector('[data-quote-draft]');
  const draftAuthor = form.querySelector('[data-quote-draft-author]');
  const draftText = form.querySelector('[data-quote-draft-text]');
  const cleanExcerpt = Array.from(excerpt.replace(/\s+/g, ' ').trim()).slice(0, 320).join('');
  if (!cleanExcerpt) return;

  if (parentInput) parentInput.value = postId;
  if (quoteInput) quoteInput.value = cleanExcerpt;
  if (draftAuthor) draftAuthor.textContent = author;
  if (draftText) draftText.textContent = `«${cleanExcerpt}»`;
  if (draftBox) {
    draftBox.hidden=false;
    draftBox.scrollIntoView({block:'center',behavior:matchMedia('(prefers-reduced-motion: reduce)').matches?'instant':'smooth'});
    if(!matchMedia('(prefers-reduced-motion: reduce)').matches)
      draftBox.animate([{opacity:.25,transform:'translateY(-5px)'},{opacity:1,transform:'none'}],{duration:230});
  }

  const textarea = form.querySelector('[data-forum-textarea]');
  if (textarea) {

    if(textarea.miro) textarea.miro.focus(); else textarea.focus();
  }
}

document.addEventListener('click', (event) => {
  const quoteBtn = event.target.closest?.('[data-quote-post]');
  if (quoteBtn) {
    const postId = quoteBtn.dataset.quotePost;
    const author = quoteBtn.dataset.quoteAuthor || 'Участник';
    const card = quoteBtn.closest('[data-post-id]');
    const sel = window.getSelection();
    const selection = card?.contains(sel?.anchorNode) && card.contains(sel.focusNode) ? sel.toString().trim() : "";
    const clone = card?.querySelector('[data-post-body]')?.cloneNode(true);
    clone?.querySelectorAll('button').forEach(b=>b.remove());
    const bodyText=clone?.textContent?.trim()||'';
    const excerpt = selection && selection.length >= 6 ? selection : Array.from(bodyText).slice(0,220).join('');
    setReplyQuote(postId, author, excerpt);
    return;
  }

  const clearBtn = event.target.closest?.('[data-quote-clear]');
  if (clearBtn) {
    const form = clearBtn.closest('[data-forum-reply-form]');
    if (!form) return;
    const parentInput = form.querySelector('[data-reply-parent-input]');
    const quoteInput = form.querySelector('[data-reply-quote-input]');
    const draftBox = form.querySelector('[data-quote-draft]');
    if (parentInput) parentInput.value = '';
    if (quoteInput) quoteInput.value = '';
    if (draftBox) draftBox.hidden = true;
    return;
  }

  const jumpLink = event.target.closest?.('[data-jump-post]');
  if (jumpLink) {
    const target = document.getElementById(`post-${jumpLink.dataset.jumpPost}`);
    if (target) {
      event.preventDefault();
      target.scrollIntoView({ behavior: 'smooth', block: 'center' });
      target.classList.add('is-flash');
      setTimeout(() => target.classList.remove('is-flash'), 1600);
    }
  }
});

paint(document);
document.addEventListener('htmx:after:swap', () => paint(document));

const area = document.querySelector('main');
if (area) {
  new MutationObserver((records) => {
    for (const r of records) {
      for (const node of r.addedNodes) {
        if (node.nodeType === 1 && (node.querySelector(codeSelector) || node.querySelector('.forum-body pre'))) {
          paint(node);
        }
      }
    }
  }).observe(area, { subtree: true, childList: true });
}

// Selection actions complement native copy, spelling and accessibility menus.
const actions = document.createElement('div');
actions.className = 'forum-selection';
actions.setAttribute('role','group');
actions.setAttribute('aria-label','Действия с выделением');
actions.hidden = true;
document.body.append(actions);
const closeActions = () => { actions.hidden = true; };
function action(label, run) {
  const button = document.createElement('button');
  button.type = 'button';
  button.textContent = label;
  button.addEventListener('pointerdown', e => e.preventDefault());
  button.addEventListener('click', async () => {
    try { await run(); closeActions(); }
    catch { button.textContent = 'Нажмите Ctrl+C'; }
  });
  actions.append(button);
}
function displayActions(rect) {
  actions.hidden = false;
  const x = (rect.left + rect.right - actions.offsetWidth) / 2;
  actions.style.left = Math.max(6, Math.min(innerWidth-actions.offsetWidth-6, x))+'px';
  const y = rect.top - actions.offsetHeight - 8;
  actions.style.top = (y >= 6 ? y : Math.min(innerHeight-actions.offsetHeight-6, rect.bottom+8))+'px';
}
function selectionTools() {
  if (actions.contains(document.activeElement)) return;
  closeActions();
  actions.replaceChildren();
  const sel = getSelection();
  if (!sel?.rangeCount || sel.isCollapsed) return;
  const range = sel.getRangeAt(0);
  const el = range.startContainer;
  const body = (el.nodeType===1 ? el : el.parentElement)?.closest('[data-post-body]');
  if (!body?.contains(range.endContainer)) return;
  const card = body.closest('[data-post-id]') || body;
  const text = sel.toString().trim();
  if (!text) return;
  if (document.querySelector('[data-forum-reply-form]')) {
    action(Array.from(text).length>320 ? 'Цитировать 320 зн.' : 'Цитировать', () => {
      sel.removeAllRanges();
      setReplyQuote(card.dataset.postId || '',card.dataset.postAuthor || '',text);
    });
  }
  action('Копировать', () => navigator.clipboard.writeText(text));
  action('Ссылка', () => {
    const link = new URL(location.href);
    link.hash = card.id;
    return navigator.clipboard.writeText(link.href);
  });
  displayActions(range.getBoundingClientRect());
}
let pending;
function scheduleTools() {
  clearTimeout(pending);
  pending = setTimeout(selectionTools,170);
}
document.addEventListener('selectionchange',scheduleTools);
document.addEventListener('select',scheduleTools,true);
document.addEventListener('pointerdown', e => { if (!actions.contains(e.target)) closeActions(); });
document.addEventListener('keydown', e => {
  if (e.key==='Escape') { clearTimeout(pending); closeActions(); }
  if (e.altKey && e.key==='F10' && !actions.hidden) { e.preventDefault(); actions.firstElementChild?.focus(); }
});
window.addEventListener('scroll',closeActions,true);
window.addEventListener('resize',closeActions);
