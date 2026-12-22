(() => {
  const box = document.querySelector('[data-transfer-desk]');
  if (!box) return;
  const status = box.querySelector('p'),
    list = box.querySelector('ul');
  async function load() {
    try {
      const r = await fetch('/admin/module-imports', {
        cache: 'no-store',
        redirect: 'error',
      });
      if (r.status === 403) return;
      if (!r.ok) throw Error();
      const { rows, totals } = await r.json();
      box.hidden = false;
      status.textContent =
        'За 7 дней · создано ' +
        (totals.saved || 0) +
        ' · требуют проверки ' +
        (totals.review || 0) +
        ' · в очереди ' +
        (totals.queued || 0);
      list.replaceChildren();
      for (const row of rows) {
        const li = document.createElement('li');
        li.className = 'wrap-anywhere border-t py-3';
        li.textContent =
          row.name +
          ' (@' +
          row.seller +
          ') · ' +
          row.address +
          ' · ' +
          (row.phase === 'pending' ? 'На проверке' : 'Подтверждён');
        if (row.proved)
          li.append(document.createTextNode(' · Код в профиле проверен'));
        const reason = document.createElement('input');
        reason.className = 'field-input';
        reason.maxLength = 400;
        reason.placeholder =
          'Как проверены полномочия или почему доступ отозван';
        reason.setAttribute('aria-label', reason.placeholder);
        li.append(reason);
        for (const approve of row.phase === 'pending'
          ? [true, false]
          : [false]) {
          const b = document.createElement('button');
          b.type = 'button';
          b.className = 'admin-link';
          b.textContent = approve
            ? 'Подтвердить управление'
            : 'Отклонить или отозвать';
          b.onclick = async () => {
            if (
              approve &&
              !confirm(
                'Проверены управление источником, полномочия автора и разрешение на автоматическое получение материалов?',
              )
            )
              return;
            if (reason.value.trim().length < 10) {
              status.textContent =
                'Укажите основание решения, минимум 10 символов.';
              reason.focus();
              return;
            }
            b.disabled = true;
            try {
              const r = await fetch('/admin/module-imports', {
                method: 'POST',
                redirect: 'error',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({
                  id: row.id,
                  approve,
                  reason: reason.value,
                }),
              });
              if (!r.ok) throw Error();
              await load();
            } catch {
              status.textContent =
                'Решение не подтверждено. Проверьте права и обновите список.';
              b.disabled = false;
            }
          };
          li.append(b);
        }
        list.append(li);
      }
    } catch {
      box.hidden = false;
      status.textContent = 'Не удалось загрузить список источников.';
    }
  }
  load();
})();
