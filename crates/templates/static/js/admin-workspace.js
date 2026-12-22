(() => {
  const palette = document.getElementById('staff-quick');
  if (!palette) return;
  const search = document.getElementById('staff-search');
  const links = [...palette.querySelectorAll('a')];
  const empty = document.getElementById('staff-search-empty');
  const fold = (text) => text.toLocaleLowerCase('ru').replaceAll('ё', 'е');
  function filter() {
    const query = fold(search.value.trim());
    for (const link of links) {
      link.hidden = !fold(`${link.textContent} ${link.dataset.group}`).includes(query);
    }
    empty.hidden = links.some((link) => !link.hidden);
  }
  search.addEventListener('input', filter);
  palette.addEventListener('close', () => { search.value = ''; filter(); });
  palette.addEventListener('keydown', (event) => {
    const visible = links.filter((link) => !link.hidden);
    if (!visible.length) return;
    if (event.key === 'Enter' && event.target === search) {
      event.preventDefault();
      visible[0].click();
    }
    if (!['ArrowDown', 'ArrowUp'].includes(event.key)) return;
    event.preventDefault();
    const index = visible.indexOf(event.target);
    if (event.key === 'ArrowUp' && index <= 0) search.focus();
    else visible[Math.min(index + (event.key === 'ArrowDown' ? 1 : -1), visible.length - 1)].focus();
  });
  document.addEventListener('keydown', (event) => {
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey || event.key.toLowerCase() !== 'k') return;
    if (document.querySelector('dialog[open]:not(#staff-quick)')) return;
    event.preventDefault();
    if (palette.open) palette.close(); else palette.showModal();
  });
  if (!('commandForElement' in HTMLButtonElement.prototype)) {
    for (const button of document.querySelectorAll('[commandfor]')) {
      button.addEventListener('click', () => document.getElementById(button.getAttribute('commandfor')).showModal());
    }
  }
})();

// Use delegated events so the connections panel also works after HTMX swaps.
document.addEventListener('change', async ({target: input}) => {
  if (!(input instanceof HTMLInputElement) || !input.matches('[data-oauth-file]')) return;
  const file = input.files?.[0], form = input.form;
  if (!file || !form) return;
  const status = form.querySelector('[data-oauth-status]');
  input.disabled = true;
  try {
    if (file.size > 32768) throw Error();
    const app = JSON.parse(await file.text()).web;
    if (typeof app?.client_id !== 'string' || !app.client_id.endsWith('.apps.googleusercontent.com') ||
        app.client_id.length > 240 || typeof app.client_secret !== 'string' || !app.client_secret.trim() ||
        app.client_secret.length > 512) throw Error();
    if (!Array.isArray(app.redirect_uris) || !app.redirect_uris.includes(input.dataset.oauthFile)) {
      status.textContent = 'В настройках Google добавьте адрес возврата ниже и скачайте JSON повторно.';
      return;
    }
    form.elements.client_id.value = app.client_id;
    form.elements.client_secret.value = app.client_secret;
    status.textContent = 'Поля заполнены. Проверьте права и нажмите «Подключить через OAuth».';
  } catch {
    status.textContent = 'Нужен JSON веб-приложения из раздела «Клиенты» Google Cloud.';
  } finally {
    input.value = '';
    input.disabled = false;
  }
});
