(() => {
  const drawer = document.getElementById('module-review-drawer');
  const body = document.getElementById('module-review-drawer-body');
  let opener = null;

  if (drawer && body) {
    document.addEventListener('click', (event) => {
      const trigger = event.target.closest('[data-open-review-drawer]');
      if (!trigger) return;
      if (event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return;
      opener = trigger;
      if (!drawer.open) {
        body.innerHTML = '<p class="text-sm text-(--muted)">Загрузка карточки модуля…</p>';
        drawer.showModal();
      }
    });

    drawer.addEventListener('click', (event) => {
      if (event.target === drawer) drawer.close();
    });

    drawer.addEventListener('close', () => {
      if (opener && opener.isConnected) opener.focus();
      opener = null;
    });

    document.body.addEventListener('htmx:after:swap', (event) => {
      if (event.target === body && !drawer.open) {
        drawer.showModal();
      }
    });

    document.body.addEventListener('htmx:after:request', (event) => {
      if (event.detail?.target === body && !event.detail?.ctx?.response?.raw?.ok) {
        body.innerHTML = '<div class="staff-dialog-head"><h2 id="review-drawer-title" class="text-lg font-bold">Не удалось загрузить карточку</h2><form method="dialog"><button class="admin-link" autofocus>Закрыть</button></form></div><p class="mt-3 text-sm text-(--muted)">Обновите страницу или откройте полную карточку модуля.</p>';
      }
    });
  }

  function syncBulkForm(form) {
    if (!form) return;
    const items = [...form.querySelectorAll('[data-bulk-item]')];
    const checked = items.filter((el) => el.checked).length;
    const counter = form.querySelector('[data-bulk-count]');
    if (counter) counter.textContent = String(checked);
    const selectAll = form.querySelector('[data-bulk-select-all]');
    if (selectAll) {
      selectAll.checked = items.length > 0 && checked === items.length;
      selectAll.indeterminate = checked > 0 && checked < items.length;
    }
    const action = form.querySelector('[data-bulk-action]');
    const cat = form.querySelector('[data-bulk-category]');
    if (action && cat) {
      cat.hidden = action.value !== 'set_category';
    }
  }

  document.addEventListener('change', (event) => {
    const form = event.target.closest('[data-bulk-form]');
    if (!form) return;
    if (event.target.matches('[data-bulk-select-all]')) {
      for (const item of form.querySelectorAll('[data-bulk-item]')) {
        item.checked = event.target.checked;
      }
    }
    syncBulkForm(form);
  });

  syncBulkForm(document.querySelector('[data-bulk-form]'));
})();
