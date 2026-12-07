const passkeyForm = document.getElementById('admin-passkey-form');
const passkeyStatus = document.getElementById('passkey-status');
const passkeyButton = passkeyForm.querySelector('button');
const recoveryPanel = document.getElementById('passkey-recovery');

async function postJson(path, data) {
  const response = await fetch(path, {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify(data)
  });
  if (!response.ok) {
    const error = new Error('Passkey request failed');
    error.status = response.status;
    throw error;
  }
  return response.json();
}

passkeyForm.addEventListener('submit', async event => {
  event.preventDefault();
  if (!window.PublicKeyCredential || !window.isSecureContext
      || !PublicKeyCredential.parseCreationOptionsFromJSON
      || !PublicKeyCredential.parseRequestOptionsFromJSON) {
    passkeyStatus.textContent = 'Для входа нужен актуальный браузер с поддержкой Passkeys и защищённый адрес сайта.';
    return;
  }
  passkeyButton.disabled = true;
  passkeyStatus.textContent = 'Ожидаем подтверждение браузера…';
  let finishing = false;
  try {
    const {action, options} = await postJson('/admin/passkey/start', {code: new FormData(passkeyForm).get('code')});
    const credential = action === 'register'
      ? await navigator.credentials.create({publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(options.publicKey)})
      : await navigator.credentials.get({publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(options.publicKey)});
    finishing = true;
    const result = await postJson('/admin/passkey/finish', {credential: credential.toJSON()});
    if (result.recovery_codes.length) {
      const codes = document.getElementById('passkey-codes');
      for (const code of result.recovery_codes) {
        const item = document.createElement('li');
        item.textContent = code;
        codes.append(item);
      }
      document.getElementById('passkey-continue').href = result.redirect;
      recoveryPanel.hidden = false;
      passkeyForm.hidden = true;
      return;
    }
    location.assign(result.redirect);
  } catch (error) {
    if (error.status === 401 || finishing) {
      passkeyStatus.textContent = 'Подтверждение не удалось. Начните вход заново.';
    } else if (error.status === 400) {
      passkeyStatus.textContent = 'Проверьте код привязки или восстановления.';
    } else {
      passkeyStatus.textContent = 'Ключ не подтверждён. Попробуйте ещё раз.';
    }
  } finally {
    passkeyButton.disabled = false;
  }
});
