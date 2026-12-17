(() => {
  const script = document.currentScript;
  const {writingPackage,writingStyle,writingKey} = script.dataset;
  const selector='textarea[data-editor-kind]';
  let bundle;
  const mounted=new Map();
  function load(field) {
    if (mounted.has(field) || field.disabled || field.readOnly || !field.isConnected) return;
    if (!bundle) {
      const css=document.createElement('link');
      css.rel='stylesheet';
      css.href=writingStyle;
      document.head.append(css);
      bundle=import(writingPackage);
    }
    mounted.set(field,null);
    bundle.then(({mount})=>{
      if (!field.isConnected || !mounted.has(field)) return;
      mounted.set(field,mount(field,writingKey,script.dataset.symbols));
    }).catch(()=>{field.hidden=false;field.removeAttribute('data-enhanced');});
  }
  const observer=new IntersectionObserver(entries=>{
    for (const entry of entries) if(entry.isIntersecting) load(entry.target);
  },{rootMargin:'160px'});
  function scan(){
    for (const [field,dispose] of mounted) if (!field.isConnected) {
      observer.unobserve(field);dispose?.();mounted.delete(field);
    }
    for (const field of document.querySelectorAll(selector)) if (!mounted.has(field)) observer.observe(field);
  }
  document.addEventListener('focusin',e=>{if(e.target.matches(selector))load(e.target)});
  document.addEventListener('htmx:after:swap',scan);
  scan();
})();
