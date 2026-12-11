const editor = document.querySelector('[data-product-faq]');

if (editor) {
  const fields = editor.querySelector('[data-faq-fields]');
  const rows = editor.querySelector('[data-faq-list]');
  const template = editor.querySelector('[data-faq-row]');
  const add = editor.querySelector('[data-faq-add]');
  const form = editor.closest('form');
  const maxPairs = 12;

  function inputs(row) {
    return [row.querySelector('[data-faq-question]'), row.querySelector('[data-faq-answer]')];
  }

  function serialize() {
    return JSON.stringify(Array.from(rows.children, row => inputs(row).map(input => input.value.trim()))
      .filter(pair => pair.some(Boolean)));
  }

  function syncRow(row) {
    const [question, answer] = inputs(row);
    question.required = Boolean(answer.value.trim());
    answer.required = Boolean(question.value.trim());
  }

  const initial = serialize();
  fields.disabled = false;
  add.disabled = rows.childElementCount >= maxPairs;
  for (const row of rows.children) syncRow(row);

  add.addEventListener('click', () => {
    if (rows.childElementCount >= maxPairs) return;
    rows.append(template.content.cloneNode(true));
    add.disabled = rows.childElementCount >= maxPairs;
    inputs(rows.lastElementChild)[0].focus();
  });

  rows.addEventListener('input', event => syncRow(event.target.closest('li')));
  rows.addEventListener('invalid', () => { editor.open = true; }, true);
  rows.addEventListener('click', event => {
    const remove = event.target.closest('[data-faq-remove]');
    if (!remove) return;
    const row = remove.closest('li');
    const next = row.nextElementSibling || row.previousElementSibling;
    row.remove();
    add.disabled = rows.childElementCount >= maxPairs;
    (next ? inputs(next)[0] : add).focus();
  });

  form.addEventListener('formdata', event => {
    const current = serialize();
    if (current !== initial) event.formData.set('faq', current);
  });
}
