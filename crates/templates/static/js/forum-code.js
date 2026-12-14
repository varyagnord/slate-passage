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

function applyMarkdownAction(textarea, action) {
  const start = textarea.selectionStart ?? 0;
  const end = textarea.selectionEnd ?? 0;
  const selected = textarea.value.slice(start, end);
  let insert = '';
  let cursorOffset = 0;

  switch (action) {
    case 'bold':
      insert = `**${selected || 'важный текст'}**`;
      cursorOffset = selected ? insert.length : 2;
      break;
    case 'code-php':
      insert = `\n\`\`\`php\n${selected || '// Код контроллера или модели OpenCart\n'}\n\`\`\`\n`;
      cursorOffset = insert.length - 5;
      break;
    case 'code-twig':
      insert = `\n\`\`\`twig\n${selected || '{# Фрагмент Twig / XML / OCMOD #}\n'}\n\`\`\`\n`;
      cursorOffset = insert.length - 5;
      break;
    case 'code-sql':
      insert = `\n\`\`\`sql\n${selected || 'SELECT * FROM oc_setting LIMIT 10;'}\n\`\`\`\n`;
      cursorOffset = insert.length - 5;
      break;
    case 'spoiler':
      insert = `\n<details>\n<summary>Лог ошибки (error.log)</summary>\n\n\`\`\`text\n${selected || 'Вставьте 15–20 строк журнала без паролей и ключей...'}\n\`\`\`\n\n</details>\n`;
      cursorOffset = insert.length;
      break;
    case 'quote':
      insert = `\n> ${selected || 'Цитата из сообщения'}\n`;
      cursorOffset = insert.length;
      break;
    case 'link':
      insert = `[${selected || 'Описание ссылки'}](https://docs.miropencart.ru/)`;
      cursorOffset = insert.length;
      break;
    default:
      return;
  }

  textarea.setRangeText(insert, start, end, 'end');
  textarea.focus();
  if (cursorOffset > 0) {
    textarea.setSelectionRange(start + cursorOffset, start + cursorOffset);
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
  const cleanExcerpt = excerpt.replace(/\s+/g, ' ').trim().slice(0, 300);
  if (!cleanExcerpt) return;

  if (parentInput) parentInput.value = postId;
  if (quoteInput) quoteInput.value = cleanExcerpt;
  if (draftAuthor) draftAuthor.textContent = author;
  if (draftText) draftText.textContent = `«${cleanExcerpt}»`;
  if (draftBox) draftBox.hidden = false;

  const textarea = form.querySelector('[data-forum-textarea]');
  if (textarea) {
    textarea.scrollIntoView({ behavior: 'smooth', block: 'center' });
    textarea.focus();
  }
}

document.addEventListener('click', (event) => {
  const toolBtn = event.target.closest?.('[data-md-action]');
  if (toolBtn) {
    const editor = toolBtn.closest('[data-forum-editor]');
    const textarea = editor?.querySelector('[data-forum-textarea]');
    if (textarea) applyMarkdownAction(textarea, toolBtn.dataset.mdAction);
    return;
  }

  const quoteBtn = event.target.closest?.('[data-quote-post]');
  if (quoteBtn) {
    const postId = quoteBtn.dataset.quotePost;
    const author = quoteBtn.dataset.quoteAuthor || 'Участник';
    const card = quoteBtn.closest('[data-post-id]');
    const selection = window.getSelection?.()?.toString().trim();
    const bodyText = card?.querySelector('[data-post-body]')?.textContent?.trim() || '';
    const excerpt = selection && selection.length >= 6 ? selection : bodyText.slice(0, 220);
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
