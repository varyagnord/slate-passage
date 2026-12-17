(() => {
  document.addEventListener('input',event=>{
    const form=event.target.closest('form[data-test-binding]');
    if(!form || event.target.name!=='test')return;
    form.elements.confirm.checked=false;
    form.querySelector('[role=alert]').hidden=true;
  });
  document.addEventListener('submit',async event=>{
    const form=event.target;
    if(!form.matches('form[data-test-binding]') || event.defaultPrevented)return;
    event.preventDefault();
    const button=form.querySelector('button'), alert=form.querySelector('[role=alert]');
    if(button.disabled)return;
    const show=text=>{
      alert.textContent=text;
      alert.hidden=false;
      form.elements.test.focus();
    };
    const field=form.elements.test;
    const raw=field.value.trim().replace(/^https?:\/\//i,'').replace(/\/+$/,'').replace(/\.$/,'');
    let host='';
    try{host=new URL('https://'+raw).hostname.replace(/^www\./,'')}catch{}
    if(!host.includes('.') || host.length>253 || /[:/@?#\\%\s]/.test(raw) || /^\d+(\.\d+){3}$/.test(host)
        || host.split('.').some(s=>!/^[a-z0-9-]{1,63}$/.test(s)||s.startsWith('-')||s.endsWith('-')))
      return show('Введите адрес без пути и порта, например test.shop.ru.');
    if(host===form.elements.main.value)return show('Тестовый домен должен отличаться от основного.');
    const body=new URLSearchParams(new FormData(form));
    body.set('test',host);
    button.disabled=true;
    form.inert=true;
    try{
      const response=await fetch(form.action,{method:'POST',body,headers:{'X-Miro-Binding':'1'},
        mode:'same-origin',redirect:'error',cache:'no-store',signal:AbortSignal.timeout(15000)});
      if(response.status===400)return show('Этот домен уже используется или лицензия изменилась. Проверьте адрес и заказ.');
      if(!response.ok)return show('Не удалось привязать домен. Обновите страницу и проверьте доступ к лицензии.');
      const {order}=await response.json();
      if(typeof order!=='string'||!/^[a-f0-9-]{36}$/.test(order))throw Error();
      const path='/account/orders/'+order+'#domains';
      if(location.pathname===path.split('#')[0])location.reload();
      else location.assign(path);
    }catch{
      show('Ответ не получен. Перед повтором проверьте привязку в заказе.');
    }finally{
      form.inert=false;
      button.disabled=false;
    }
  });
})();
