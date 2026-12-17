// The order and its payment status always come from the authenticated server.
(() => {
  let sdk, busy=false;
  function loadSdk() {
    return sdk ??= new Promise((resolve,reject) => {
      const script=document.createElement('script');
      script.src='https://widget.cloudpayments.ru/bundles/cloudpayments.js';
      script.referrerPolicy='no-referrer';
      const timeout=setTimeout(reject,10000);
      script.onload=()=>{clearTimeout(timeout);resolve()};
      script.onerror=()=>{clearTimeout(timeout);reject()};
      document.head.append(script);
    });
  }
  window.miroPay=async (id,current) => {
    if(busy || !/^[0-9a-f-]{36}$/.test(id)) throw new Error();
    busy=true;
    let widget;
    try {
      await loadSdk();
      widget=new window.cp.CloudPayments();
    } catch {
      busy=false;
      throw Object.assign(new Error(),{beforeStart:true});
    }
    const response=await fetch('/account/orders/'+id,{
      method:'POST',headers:{'X-Miro-Widget':'1'},cache:'no-store',
      redirect:'error',signal:AbortSignal.timeout(10000)
    });
    if(!response.ok)throw new Error();
    const intent=await response.json();
    if(intent.externalId!==id || !current()) throw new Error();
    // Never open a second checkout on cancellation, timeout or unknown outcome.
    await widget.start(intent);
  };
  const card=()=>document.getElementById('order-card');
  const id=card()?.dataset.id;
  if(!id){
    window.addEventListener('pageshow', event=>{if(event.persisted && busy)location.reload()});
    return;
  }
  const path=location.pathname;
  const reload=()=>{if(location.pathname===path && card()?.dataset.id===id)location.replace(path)};
  document.addEventListener('submit',async event=>{
    const form=event.target;
    if(!form.matches('[data-order-pay]') || event.defaultPrevented)return;
    if(busy){event.preventDefault();return}
    if(!form.hasAttribute('data-widget') || event.submitter?.name==='hosted'){busy=true;return}
    event.preventDefault();
    form.querySelectorAll('button').forEach(button=>button.disabled=true);
    const note=form.querySelector('[data-payment-note]');
    note.textContent='Подключаем CloudPayments…';
    try {
      await window.miroPay(id,()=>form.isConnected && card()?.dataset.id===id);
    } catch(error) {
      if(error?.beforeStart){
        form.removeAttribute('data-widget');
        form.querySelector('[name="hosted"]')?.remove();
        form.querySelector('button').disabled=false;
        note.textContent='Виджет недоступен. Оплата откроется на сайте CloudPayments.';
        return;
      }
    }
    reload();
  });
  try {
    const [order,time]=JSON.parse(sessionStorage.getItem("continueOrder") || "[]");
    sessionStorage.removeItem("continueOrder");
    if(order===id && Date.now()>=time && Date.now()-time<15000 && document.referrer && new URL(document.referrer).origin===location.origin) {
      card().querySelector("form[data-order-pay]")?.requestSubmit();
    }
  } catch {}
  window.addEventListener('pageshow',event=>{if(event.persisted)reload()});
})();
