const editor = document.querySelector('#presentation-editor');
if (editor) {
  function items(container) {
    return Array.from(container.querySelectorAll(':scope > [data-id]'), row => ({
      id: row.dataset.id,
      enabled: row.querySelector('input[type="checkbox"]').checked,
      label: row.querySelector('input[type="text"]')?.value.trim() ?? row.dataset.label
    }));
  }
  const menu = editor.querySelector('[data-items="menu"]');
  const pages = editor.querySelector('[data-items="pages"]');
  const preview = editor.querySelector('[data-preview]');
  const mobile = editor.querySelector('[data-mobile-preview]');
  function render() {
    preview.classList.toggle('flex-col', mobile.checked);
    preview.classList.toggle('max-w-xs', mobile.checked);
    const hidden = new Set(items(pages).filter(item => !item.enabled).map(item => item.id));
    const links = items(menu).filter(item => item.enabled && !hidden.has(item.id));
    preview.replaceChildren(...links.map(item => {
      const node = document.createElement('span');
      node.textContent = item.label;
      return node;
    }));
    if (!links.length) preview.textContent = 'Нет видимых пунктов';
  }
  editor.addEventListener('click', event => {
    const button = event.target.closest('button');
    if (!button) return;
    if (button.dataset.tab) {
      for (const tab of editor.querySelectorAll('[data-tab]')) {
        tab.setAttribute('aria-pressed', String(tab === button));
      }
      for (const panel of editor.querySelectorAll('[data-panel]')) {
        panel.hidden = panel.dataset.panel !== button.dataset.tab;
      }
    }
    if (button.dataset.move) {
      const row = button.closest('[data-id]');
      if (button.dataset.move === 'up' && row.previousElementSibling) row.previousElementSibling.before(row);
      if (button.dataset.move === 'down' && row.nextElementSibling) row.nextElementSibling.after(row);
      button.focus();
      render();
    }
  });
  editor.addEventListener('input', render);
  editor.addEventListener('submit', async event => {
    event.preventDefault();
    const status = editor.querySelector('[data-status]');
    const button = editor.querySelector('button:not([type])');
    button.disabled = true;
    try {
      const layout = {
        card_video: editor.querySelector('[data-card-video]').value,
        card_previews: editor.querySelector('[data-card-previews]').checked,
        menu: items(menu),
        pages: items(pages),
        groups: Array.from(editor.querySelectorAll('[data-group]'), group => ({id: group.dataset.group, items: items(group)}))
      };
      const response = await fetch('/admin/presentation', {
        method: 'POST',
        headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({revision: Number(editor.dataset.revision), layout})
      });
      if (response.redirected) location.assign(response.url);
      else status.textContent = response.status === 409
        ? 'Настройки уже изменились. Обновите страницу.'
        : 'Не удалось сохранить. Проверьте подписи и попробуйте ещё раз.';
    } catch {
      status.textContent = 'Связь потеряна. Повторите сохранение.';
    } finally { button.disabled = false; }
  });
  render();
}
