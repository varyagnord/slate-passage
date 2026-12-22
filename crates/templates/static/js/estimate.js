(() => {
  const fields = document.querySelector('[data-estimate]');
  if (!fields) return;
  const [price, count, rate] = fields.elements;
  const outputs = fields.nextElementSibling.querySelectorAll('span,strong');
  const fmt = new Intl.NumberFormat(document.documentElement.lang || 'ru', { maximumFractionDigits: 2 });
  function update() {
    const unit = Math.round(price.valueAsNumber * 100);
    const gross = unit * count.valueAsNumber;
    const fee = Math.round(unit * Number(rate.value) / 100) * count.valueAsNumber;
    const valid = price.validity.valid && count.validity.valid;
    [gross, fee, gross - fee].forEach((value,i) => {
      outputs[i].textContent = valid ? fmt.format(value / 100) + ' ₽' : '—';
    });
  }
  fields.disabled = false;
  fields.addEventListener('input',update);
  fields.addEventListener('change',update);
  update();
})();
