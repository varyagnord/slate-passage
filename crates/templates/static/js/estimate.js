(() => {
  const fields = document.querySelector('[data-estimate]');
  if (!fields) return;
  const [price, modules, count, rate, corporate] = fields.elements;
  const outputs = fields.nextElementSibling.querySelectorAll('span,strong');
  const fmt = new Intl.NumberFormat(document.documentElement.lang || 'ru', {maximumFractionDigits:2});
  const base = Number(fields.dataset.base);
  function update() {
    const valid = [price,modules,count].every(input => input.validity.valid);
    const unit = Math.round(price.valueAsNumber * 100);
    const sales = count.valueAsNumber;
    const products = modules.valueAsNumber;
    const gross = unit * sales * products;
    const extra = corporate.checked ? Number(fields.dataset.extra) : 0;
    // The ledger truncates each line in kopecks. The crossing order is covered in full.
    const charge = bps => Math.trunc(unit * (bps + extra) / 10000);
    const start = fields.dataset.open === 'true' && rate.value === 'start';
    const free = start ? Math.min(sales,Number(fields.dataset.limit),Math.ceil(Number(fields.dataset.cap) / unit)) : 0;
    const effective = Math.min(base, start ? Number(fields.dataset.first) : rate.value === 'direct' ? Number(fields.dataset.direct) : base);
    const fee = (free * charge(0) + (sales - free) * charge(effective)) * products;
    const saved = charge(base) * sales * products - fee;
    [gross,fee,saved,gross-fee].forEach((value,i) => {
      outputs[i].textContent = valid ? fmt.format(value / 100) + ' ₽' : '—';
    });
  }
  fields.disabled = false;
  fields.addEventListener('input',update);
  fields.addEventListener('change',update);
  update();
})();
