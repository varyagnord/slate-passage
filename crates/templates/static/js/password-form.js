const form = document.querySelector('[data-password-form]');
if (form) {
  const password = form.elements.password;
  const confirmation = form.elements.confirmation;
  const items = Object.fromEntries([...form.querySelectorAll('[data-rule]')].map(item => [item.dataset.rule, item]));

  function update() {
    const value = password.value;
    const length = [...value].length;
    const rules = {
      length: length >= 8 && length <= 128,
      upper: /\p{Lu}/u.test(value),
      digit: /\p{Nd}/u.test(value),
      symbol: /[\p{P}\p{S}]/u.test(value),
      match: value !== '' && value === confirmation.value,
    };
    for (const [name, passed] of Object.entries(rules)) {
      items[name].toggleAttribute('data-passed', passed);
    }
    const {match, ...passwordRules} = rules;
    password.setCustomValidity(!value || Object.values(passwordRules).every(Boolean) ? '' : form.dataset.rulesError);
    confirmation.setCustomValidity(!confirmation.value || match ? '' : form.dataset.matchError);
  }

  for (const toggle of form.querySelectorAll('[data-password-toggle]')) {
    const field = document.getElementById(toggle.getAttribute('aria-controls'));
    toggle.hidden = false;
    toggle.addEventListener('click', () => {
      const shown = field.type === 'password';
      const {selectionStart, selectionEnd} = field;
      field.type = shown ? 'text' : 'password';
      field.setSelectionRange(selectionStart, selectionEnd);
      toggle.setAttribute('aria-pressed', shown);
      toggle.querySelector('[data-eye-slash]').toggleAttribute('hidden', !shown);
    });
  }
  form.addEventListener('input', update);
  form.addEventListener('change', update);
  form.querySelector('[type=submit]').addEventListener('click', update);
  window.addEventListener('pageshow', update);
  update();
}
