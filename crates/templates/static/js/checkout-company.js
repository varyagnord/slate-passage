const details = document.querySelector('[data-company-details]');
if (details) {
  const form = details.closest('form');
  const update = () => {
    const company = form.elements.payment_method.value !== 'card';
    details.hidden = !company;
    details.disabled = !company;
    for (const name of ['company_name', 'company_inn', 'company_address']) {
      form.elements[name].required = company;
    }
  };
  form.addEventListener('change', event => {
    if (event.target.name === 'payment_method') update();
  });
  update();
}
