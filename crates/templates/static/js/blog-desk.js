(() => {
  const form=document.querySelector('form[data-writing-editor]');
  if (!form) return;
  if (location.hash==='#rules' && document.querySelector('#rules')) document.querySelector('#rules').open=true;
  const $=id=>document.getElementById(id);
  const text=$('post-text'), cover=$('cover'), img=$('blog-cover'), status=$('cover-info');
  function showCover(){
    const path=cover.value.trim();
    img.hidden=true;
    if (!/^\/(media\/images\/[a-f0-9-]{36}|static\/editorial\/(notify|speed|cache|modules))\.avif$/.test(path)){
      img.removeAttribute('src');
      status.textContent=path?'Проверьте путь к AVIF в медиатеке.':'Для Дзена добавьте обложку AVIF шириной от 700 px.';
      return;
    }
    img.src=path;
  }
  img.onload=()=>{
    img.hidden=false;
    status.textContent=img.naturalWidth+' × '+img.naturalHeight+' px · AVIF · '+(img.naturalWidth<700?'Узкая обложка для Дзена':'Ширина подходит. Импорт проверьте в Студии.');
  };
  img.onerror=()=>{img.hidden=true;status.textContent='Не удалось загрузить обложку.'};
  cover.addEventListener('change',showCover);
  showCover();
  $('use-cover').hidden=false;
  $('use-cover').onclick=()=>{
    const url=document.querySelector('[data-media-url]')?.value;
    if (!url){status.textContent='Сначала загрузите изображение.';return}
    cover.value=url;
    cover.dispatchEvent(new Event('input',{bubbles:true}));
    showCover();
  };
  $('md-tools').hidden=false;
  $('md-tools').addEventListener('click',event=>{
    const mark=event.target.dataset.wrap;
    if (!mark) return;
    const a=text.selectionStart,b=text.selectionEnd;
    const picked=text.value.slice(a,b);
    const suffix=mark.endsWith(' ')?'':mark;
    text.setRangeText(mark+picked+suffix,a,b,'end');
    text.focus();
    text.setSelectionRange(a+mark.length,b+mark.length);
    text.dispatchEvent(new Event('input',{bubbles:true}));
  });
  function metrics(){
    const n=Array.from(text.value.trim()).length;
    $('article-metrics').textContent=n+' знаков · '+Math.ceil(n/1200)+' мин чтения · заголовков '+(text.value.match(/^#{2,4}\s/gm)||[]).length+(text.value.includes('Требует проверки')?' · Остались пометки ИИ':'');
  }
  metrics();
  let active;
  form.addEventListener('input',()=>{
    active?.abort();
    $('channel-view').hidden=true;
    metrics();
  });
  $('channel-preview').hidden=false;
  $('channel-preview').onclick=async()=>{
    active?.abort();
    const ctrl=active=new AbortController();
    $('channel-view').hidden=false;
    $('channel-status').textContent='Проверяем…';
    $('dzen-sample').replaceChildren();
    $('vk-sample').value=$('max-sample').value='';
    try{
      const data={text:text.value,cover:cover.value.trim(),title:$('post-title').value,excerpt:$('post-excerpt').value,slug:$('post-slug')?.value||form.dataset.slug,channels:true};
      const response=await fetch(form.dataset.preview,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(data),signal:ctrl.signal,cache:'no-store'});
      if(!response.ok) throw Error();
      const sample=await response.json();
      if(ctrl.signal.aborted) return;
      $('channel-status').textContent=sample.notice;
      $('dzen-sample').innerHTML=sample.dzen;
      $('vk-sample').value=sample.vk;
      $('max-sample').value=sample.max;
    } catch {
      if(!ctrl.signal.aborted) $('channel-status').textContent='Проверка недоступна. Сохраните текст и проверьте вход.';
    }
  };
})();
