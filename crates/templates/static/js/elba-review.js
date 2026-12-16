// Integer kopecks, including refunds. Never send input to another origin.
(() => {
  function cents(input) {
    const m = /^(-?)([0-9]{1,14})(?:[,.]([0-9]{1,2}))?$/.exec(input.replace(/[\s₽]/g,'').replace('−','-'));
    if (!m) return null;
    return (m[1] ? -1n : 1n) * (BigInt(m[2])*100n+BigInt((m[3]||'').padEnd(2,'0')));
  }
  function rub(n) {
    return (n<0n ? '−':'')+String((n<0n?-n:n)/100n)+','+String((n<0n?-n:n)%100n).padStart(2,'0');
  }
  document.addEventListener('input',event=>{
    const el=event.target;
    if (!el.matches('[data-elba-value]')) return;
    const panel=el.closest('[data-elba]');
    const value=cents(el.value), expected=cents(panel.dataset.elba);
    const msg=panel.querySelector('output');
    if (expected===null || value===null) { msg.textContent=el.value?'Введите рубли и копейки.':'';return; }
    const diff=expected-value;
    msg.textContent=diff===0n?'Суммы совпадают.':(diff>0n?'Увеличьте на ':'Уменьшите на ')+rub(diff<0n?-diff:diff)+' ₽. Итоговое значение — '+rub(expected)+' ₽.';
  });
  document.addEventListener('click',async event=>{
    const button=event.target.closest('[data-copy-income]');
    if (!button) return;
    const amount=cents(button.closest('[data-elba]').dataset.elba);
    if(amount===null) return;
    try { await navigator.clipboard.writeText(rub(amount).replace('−','-'));button.textContent='Скопировано'; }
    catch {button.textContent='Выделите сумму вручную';}
  });
})();
