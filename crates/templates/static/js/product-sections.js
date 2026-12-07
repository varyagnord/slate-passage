for (const group of document.querySelectorAll('[data-extra-sections]')) {
  const serialized = group.querySelector('input[type=hidden]');
  const choices = [...group.querySelectorAll('input[type=checkbox]')];
  const primary = serialized.form.elements.category_id;
  function refresh() {
    for (const choice of choices) choice.disabled = choice.value === primary.value;
    serialized.value = choices.filter(choice => choice.checked && !choice.disabled).map(choice => choice.value).join(',');
  }
  serialized.disabled = false;
  group.hidden = false;
  primary.addEventListener('change', refresh);
  group.addEventListener('change', refresh);
  refresh();
}
