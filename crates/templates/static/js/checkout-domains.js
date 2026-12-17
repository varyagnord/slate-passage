(() => {
  const box=document.querySelector('[data-domain-inputs]');
  if(!box)return;
  const form=box.closest('form'), qty=form.elements.quantity;
  const deferred=form.querySelector('[data-deferred-toggle]');
  const first=box.querySelector('[data-license]');
  const rows=[first];
  const fields=row=>Array.from(row.querySelectorAll('input'));
  const hostname=value=>value.trim().toLowerCase().replace(/^https?:\/\//,'').split('/')[0].replace(/^www\./,'').replace(/\.$/,'');
  function validate(){
    const seen=new Set();
    for(const row of rows)for(const field of fields(row)){
      field.setCustomValidity('');
      if(field.disabled||!field.value)continue;
      const name=hostname(field.value);
      if(!name||/[\s,;@?#]/.test(name)||!name.includes('.'))field.setCustomValidity('Введите один домен магазина');
      else if(seen.has(name))field.setCustomValidity('Этот домен уже указан');
      seen.add(name);
    }
  }
  function sync(){
    const count=Math.max(1,Math.min(100,Math.trunc(Number(qty.value)||1)));
    box.hidden=!!deferred?.checked;
    while(rows.length<count){
      const next=first.cloneNode(true);
      for(const field of fields(next)){field.value='';field.removeAttribute('name')}
      rows.at(-1).after(next);
      rows.push(next);
    }
    rows.forEach((row,i)=>{
      row.hidden=i>=count;
      row.classList.toggle('hidden',row.hidden);
      for(const field of fields(row))field.disabled=row.hidden||box.hidden;
    });
    validate();
  }
  form.addEventListener('formdata',e=>{
    for(const [name,selector] of [['domains','[data-main-domains]'],['test_domains','[data-test-domain]']]){
      const values=Array.from(box.querySelectorAll(selector)).filter(f=>!f.disabled).map(f=>f.value.trim());
      e.formData.set(name,values.join('\n'));
    }
  });
  box.addEventListener('input',validate);
  qty.addEventListener('input',sync);
  deferred?.addEventListener('change',sync);
  window.addEventListener('pageshow',sync);
  sync();
})();
