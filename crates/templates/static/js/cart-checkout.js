(() => {
  const form = document.querySelector('[data-unified]');
  if (!form) return;
  const rows = [...form.querySelectorAll('[data-product]')];
  const pay = form.querySelector('[data-pay]');
  const money = n => { const f = n % 100 === 0 ? 0 : 2; return new Intl.NumberFormat('ru-RU',{style:'currency',currency:'RUB',minimumFractionDigits:f,maximumFractionDigits:f}).format(n/100); };
  const slots = row => row.querySelector('[data-slots]');
  const append = row => {
    const field = row.querySelector('template').content.cloneNode(true);
    field.querySelector('[data-label]').textContent = 'Лицензия ' + (slots(row).querySelectorAll(":scope > fieldset").length+1);
    slots(row).append(field);
  };
  const count = () => form.querySelectorAll('[data-slots] > fieldset').length;
  function refresh() {
    let total = 0;
    rows.forEach((row,i) => {
      const n = slots(row).querySelectorAll(":scope > fieldset").length, price = Number(row.dataset.price);
      row.querySelector('[data-less]').disabled = n < 2;
      row.querySelector('[data-more]').disabled = count() >= 12;
      row.querySelector('[data-count]').textContent = n;
      row.querySelector('[data-subtotal]').textContent = money(n*price);
      form.querySelectorAll('[data-sum]')[i].textContent = money(n*price);
      form.querySelectorAll('[data-math]')[i].textContent = n+' × '+money(price);
      total += n*price;
    });
    form.querySelector('[data-total]').textContent = money(total);
    pay.textContent = 'Оплатить '+money(total);
    pay.disabled = form.hasAttribute("data-preview") || count() < 1 || count() > 12;
  }
  for(const row of rows) {
    append(row);
    row.querySelector('[data-more]').onclick = () => {
      if(count() >= 12) return;
      append(row); refresh();
      slots(row).querySelector('fieldset:last-of-type').querySelector('[data-main]')?.focus();
    };
    row.querySelector('[data-less]').onclick = () => {
      if(slots(row).querySelectorAll(":scope > fieldset").length > 1) slots(row).querySelector('fieldset:last-of-type').remove();
      refresh();
    };
    row.onchange = e => {
      if (!e.target.matches('[data-later]')) return;
      const field = e.target.closest('fieldset');
      field.querySelectorAll('[data-main], [data-test]').forEach(x=>x.disabled=e.target.checked);
      const details=field.querySelector('[data-addresses]');
      if(details) details.hidden=e.target.checked;
    };
  }
  const alert = form.querySelector('[data-cart-error]');
  const fail = (message,input) => {
    alert.textContent=message;
    alert.hidden=false;
    if(input){
      input.setAttribute('aria-invalid','true');
      input.setCustomValidity(message);
      input.focus();
      input.reportValidity();
    } else alert.focus();
  };
  form.addEventListener('input',()=>{
    for(const input of form.querySelectorAll('[aria-invalid]')){
      input.setCustomValidity('');
      input.removeAttribute('aria-invalid');
    }
    alert.hidden=true;
  });
  const normalize = raw => {
    const host=raw.trim().replace(/^https?:\/\//i,'').replace(/\/+$/,'').replace(/\.$/,'');
    if(!host || /[:/@?#\\%\s]/.test(host)) return '';
    try {
      const domain=new URL('https://'+host).hostname.replace(/^www\./,'');
      if(!domain.includes('.') || domain.length>253 || /^\d+(\.\d+){3}$/.test(domain) ||
         domain.split('.').some(s=>!/^[a-z0-9-]{1,63}$/.test(s)||s.startsWith('-')||s.endsWith('-'))) return '';
      return domain;
    } catch {return '';}
  };
  form.onsubmit = async e => {
    e.preventDefault();
    if(pay.disabled || form.inert || form.hasAttribute('data-preview'))return;
    const lines = [];
    for(const row of rows) {
      const seen = new Set();
      for(const field of slots(row).querySelectorAll(':scope > fieldset')) {
        const later = !!field.querySelector('[data-later]')?.checked;
        const line={slug:row.dataset.product,terms:row.dataset.terms,price:Number(row.dataset.price),later,main:'',test:''};
        if(!later) for(const key of ['main','test']){
          const input=field.querySelector('[data-'+key+']');
          if(!input || key==='test' && !input.value.trim()) continue;
          const domain=normalize(input.value);
          if(!domain)return fail('Введите домен без пути и порта, например shop.ru.',input);
          if(seen.has(domain))return fail('Этот домен уже указан для данного модуля. Выберите другой домен.',input);
          seen.add(domain);
          line[key]=domain;
        }
        lines.push(line);
      }
    }
    form.elements.licenses.value = JSON.stringify(lines);
    const body=new URLSearchParams(new FormData(form));
    form.inert=true;
    pay.disabled=true;
    pay.textContent='Проверяем заказ…';
    const ctrl=new AbortController();
    const timer=setTimeout(()=>ctrl.abort(),45000);
    let next;
    try {
      const result=await fetch(form.action,{method:'POST',body,signal:ctrl.signal,mode:'same-origin',
        headers:{'X-Cart-Response':'json'},cache:'no-store',redirect:'error'});
      const data=await result.json();
      if(result.ok && typeof data.next==='string' && /^\/account\/orders\/[a-f0-9-]{36}$/.test(data.next)) {
        next=data.next;
        try {
          sessionStorage.setItem('checkoutCart:'+next.split('/').pop(),
            JSON.stringify({time:Date.now(),slugs:[...new Set(lines.map(l=>l.slug))]}));
        } catch {}
        if (data.widget === true) {
          pay.textContent='Открываем оплату…';
          try {
            await window.miroPay(next.split('/').pop(), () => form.isConnected);
          } catch (error) {
            if (error?.beforeStart) next+='?payment=unavailable';
          }
        }
        location.assign(next);
      } else {
        alert.textContent=data.error || 'Проверьте вход в кабинет и обновите корзину.';
        if(result.status===409 && typeof data.pending==='string' && /^\/account\/orders\/[a-f0-9-]{36}$/.test(data.pending)){
          const link=document.createElement('a');
          link.href=data.pending;
          link.textContent='Открыть заказ →';
          link.className='admin-link block mt-2';
          alert.append(link);
        }
      }
    } catch {
      alert.textContent='Не получили ответ. Проверьте «Мои заказы» или повторите отправку этой формы.';
    } finally {
      clearTimeout(timer);
      if(!next){
        form.inert=false;
        refresh();
        alert.hidden=false;
        alert.focus();
      }
    }
  };
  form.addEventListener('input',()=>{alert.hidden=true});
  window.addEventListener('pageshow',()=>{form.inert=false;refresh()});
  refresh();
})();
