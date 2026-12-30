(() => {
  // The navigation mixes account sections with links to standalone pages.
  const tabs=[...document.querySelectorAll('.buyer-tabs a[href^="#"]')]
    .filter(a=>document.getElementById(a.hash.slice(1)));
  if(!tabs.length)return;
  const panel=a=>document.getElementById(a.hash.slice(1));
  function show(){
    const target=document.getElementById(location.hash.slice(1));
    const query=new URLSearchParams(location.search);
    const selected=tabs.find(a=>target && panel(a)?.contains(target))
      || (query.has('orders_page') && !query.has('library_page') && tabs.find(a=>a.hash==='#orders'))
      || tabs[0];
    for(const a of tabs){
      const section=panel(a);
      if(section)section.hidden=a!==selected;
      if(a===selected)a.setAttribute('aria-current','location');
      else a.removeAttribute('aria-current');
    }
  }
  show();
  window.addEventListener('hashchange',show);
  window.addEventListener('popstate',show);
  for(const a of tabs)a.addEventListener('click',event=>{
    if(event.defaultPrevented || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)return;
    event.preventDefault();
    if(location.hash!==a.hash)history.pushState(null,'',a.hash);
    show();
  });
  // Load the provider only on the dedicated payment page.
  for(const a of document.querySelectorAll('[data-continue]'))a.addEventListener('click',event=>{
    if(event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)return;
    try{sessionStorage.setItem('continueOrder',JSON.stringify([a.dataset.continue,Date.now()]))}catch{}
  });
})();
