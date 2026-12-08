document.addEventListener('htmx:after:request', event => {
  const {ctx} = event.detail;
  const form = event.target.closest?.('[data-thread-compose]');
  if (!form || !ctx?.response?.raw.ok) return;
  form.reset();
  document.querySelector('#thread-feedback').replaceChildren();
});
