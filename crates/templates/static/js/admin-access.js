(() => {
  const status = document.querySelector('[data-access-status]');
  const accept = document.querySelector('[data-accept-access]');
  if (accept) {
    const token = location.hash.slice(1);
    if (/^[A-Za-z0-9_-]{43}$/.test(token)) {
      accept.elements.token.value = token;
      accept.querySelector('button.primary-button').disabled = false;
      const check = () => accept.elements.confirm.setCustomValidity(
        accept.elements.password.value === accept.elements.confirm.value ? '' : 'Пароли должны совпадать.'
      );
      accept.addEventListener('input', check);
    } else {
      accept.hidden = true;
      status.textContent = 'Откройте ссылку целиком или попросите владельца выдать новую.';
    }
  }

  document.querySelector('[data-copy-access]')?.addEventListener('click', async () => {
    const field = document.querySelector('[data-access-secret]');
    try {
      await navigator.clipboard.writeText(field.value);
      status.textContent = 'Скопировано';
    } catch {
      field.select();
      status.textContent = 'Скопируйте выделенный текст.';
    }
  });

  const oss = document.querySelector('[data-oss-curator-root]');
  const list = oss || document.querySelector('[data-access-list]');
  if (!list) return;
  for (const select of list.querySelectorAll('select[name=mode]')) {
    select.addEventListener('change', () => {
      select.form.querySelector('[data-password-warning]').hidden = select.value !== 'password';
    });
  }
  async function post(url, data) {
    const res = await fetch(url, {method:'POST', headers:{'Content-Type':'application/json', Accept:'application/json'}, body:JSON.stringify(data)});
    if (!res.ok || res.redirected) throw new Error();
    return res.json();
  }
  if (oss) {
    oss.addEventListener('change', e => {
      if (!e.target.matches('select[name=reason]')) return;
      const field = e.target.form.elements.comment;
      field.required = e.target.value === 'other';
      field.placeholder = field.required ? 'Укажите причину' : 'Необязательно';
    });
  }
  let busy = false;
  let approved = false;
  list.addEventListener('submit', async event => {
    if (event.target.method === 'dialog') return;
    if (approved) { approved = false; return; }
    if (oss && event.submitter?.getAttribute('formaction') === '/admin/oss-curator/check') return;
    if (oss && event.target.elements.edit_sources && !event.target.querySelector('details input[type=checkbox]:checked:not([name=wordstat_api])')) {
      event.preventDefault();
      event.stopImmediatePropagation();
      document.getElementById('oss-settings-status').textContent = 'Выберите хотя бы один источник тем помимо Вордстата.';
      return;
    }
    if (oss && event.target.matches('[data-oss-review]')) {
      status.textContent = '';
      const replace = event.target.elements.namedItem('replace');
      if (replace) {
        replace.value = event.submitter?.hasAttribute('data-replace') ? '1' : '';
        if (replace.value) event.submitter.textContent = 'Ищем замену…';
      }
      return;
    }
    if (oss && event.target.matches('[data-oss-discovery]')) {
      status.textContent = '';
      document.getElementById('oss-autopilot-status').textContent = 'Ищем подходящие репозитории…';
      return;
    }
    event.preventDefault();
    if (oss) event.stopImmediatePropagation();
    if (busy) return;
    const form = event.target;
    const button = event.submitter;
    if (oss) {
      form.before(status);
      status.textContent = '';
    }
    if (button?.value === 'mail' && !form.elements.email.value.trim()) {
      form.elements.email.focus();
      status.textContent = 'Введите адрес для письма.';
      return;
    }
    busy = true;
    try {
      const {ready, method} = await post('/admin/security/verify', {});
      if (!ready && method === 'password') {
        const dialog = document.querySelector('#staff-confirm-password');
        const field = dialog.querySelector('input');
        field.value = '';
        dialog.returnValue = '';
        const closed = new Promise(resolve => dialog.addEventListener('close', resolve, {once:true}));
        dialog.showModal();
        field.focus();
        await closed;
        const data = new URLSearchParams({password:field.value});
        field.value = '';
        if (dialog.returnValue !== 'ok') return;
        const response = await fetch('/admin/security/password', {method:'POST', headers:{Accept:'application/json'}, body:data});
        if (!response.ok || response.redirected) throw new Error();
      } else if (!ready) {
        status.textContent = 'Подтвердите действие ключом владельца.';
        const {options, action} = await post('/admin/passkey/start', {});
        if (action !== 'authenticate') throw new Error();
        const key = await navigator.credentials.get({publicKey:PublicKeyCredential.parseRequestOptionsFromJSON(options.publicKey)});
        await post('/admin/passkey/finish', {credential:key.toJSON()});
      }
      if (oss) {
        status.textContent = '';
      }
      approved = true;
      form.requestSubmit(button || undefined);
      approved = false;
    } catch {
      status.textContent = 'Действие не выполнено. Проверьте подтверждение входа и повторите попытку.';
    } finally { busy = false; approved = false; }
  }, Boolean(oss));
})();
