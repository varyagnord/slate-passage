(() => {
  const form = document.querySelector('[data-unified]');
  if (!form) return;
  const rows = [...form.querySelectorAll('[data-product]')];
  const pay = form.querySelector('[data-pay]');
  const money = n => new Intl.NumberFormat('ru-RU',{style:'currency',currency:'RUB',minimumFractionDigits:0}).format(n/100);
  const slots = row => row.querySelector('[data-slots]');
  const append = row => {
    const field = row.querySelector('template').content.cloneNode(true);
    field.querySelector('[data-label]').textContent = 'Лицензия ' + (slots(row).childElementCount+1);
    slots(row).append(field);
  };
  const count = () => form.querySelectorAll('fieldset').length;
  function refresh() {
    let total = 0;
    rows.forEach((row,i) => {
      const n = slots(row).childElementCount, price = Number(row.dataset.price);
      row.querySelector('[data-less]').disabled = n < 2;
      row.querySelector('[data-more]').disabled = count() >= 12;
      row.querySelector('[data-count]').textContent = n;
      row.querySelector('[data-subtotal]').textContent = money(n*price);
      form.querySelectorAll('[data-sum]')[i].textContent = money(n*price);
      form.querySelectorAll('[data-math]')[i].textContent = n+' × '+money(price);
      total += n*price;
    });
    form.querySelector('[data-total]').textContent = money(total);
    pay.textContent = 'К оплате · '+money(total);
    pay.disabled = form.hasAttribute("data-preview") || count() < 1 || count() > 12;
  }
  for(const row of rows) {
    append(row);
    row.querySelector('[data-more]').onclick = () => {
      if(count() >= 12) return;
      append(row); refresh();
      slots(row).lastElementChild.querySelector('[data-main]')?.focus();
    };
    row.querySelector('[data-less]').onclick = () => {
      if(slots(row).childElementCount > 1) slots(row).lastElementChild.remove();
      refresh();
    };
    row.onchange = e => {
      if (!e.target.matches('[data-later]')) return;
      const field = e.target.closest('fieldset');
      field.querySelectorAll('[data-main], [data-test]').forEach(x=>x.disabled=e.target.checked);
      const details=field.querySelector('details');
      if(details) details.hidden=e.target.checked;
    };
  }
  form.onsubmit = e => {
    if(pay.disabled){e.preventDefault();return;}
    const lines = [];
    for(const row of rows) for(const field of slots(row).children) {
      const later = !!field.querySelector('[data-later]')?.checked;
      const value = sel => later ? '' : field.querySelector(sel)?.value.trim() || '';
      lines.push({slug:row.dataset.product,price:Number(row.dataset.price),later,main:value('[data-main]'),test:value('[data-test]')});
    }
    form.elements.licenses.value = JSON.stringify(lines);
    try {
      sessionStorage.setItem('checkoutCart:'+form.elements.request.value,
        JSON.stringify({time:Date.now(),slugs:[...new Set(lines.map(l=>l.slug))]}));
    } catch {}
    pay.disabled=true;
  };
  window.addEventListener('pageshow',refresh);
  refresh();
})();
