(() => {
  const links=[...document.querySelectorAll('.buyer-tabs a')];
  if(!links.length)return;
  function show(){
    const target=document.getElementById(location.hash.slice(1));
    const selected=links.find(a=>document.querySelector(a.hash)?.contains(target))
      || (location.search.includes('orders_page=') ? links[1] : links[0]);
    for(const a of links){
      document.querySelector(a.hash).hidden=a!==selected;
      if(a===selected)a.setAttribute('aria-current','location');
      else a.removeAttribute('aria-current');
    }
  }
  show();
  window.addEventListener('hashchange',show);
  window.addEventListener('popstate',show);
  for(const a of links)a.addEventListener('click',event=>{
    if(event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)return;
    event.preventDefault();
    history.pushState(null,'',a.hash);
    show();
  });
  // Load the provider only on the dedicated payment page.
  for(const a of document.querySelectorAll('[data-continue]'))a.addEventListener('click',event=>{
    if(event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)return;
    try{sessionStorage.setItem('continueOrder',JSON.stringify([a.dataset.continue,Date.now()]))}catch{}
  });
})();
