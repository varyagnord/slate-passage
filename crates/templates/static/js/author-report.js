(() => {
  const report=document.getElementById('author-report');
  if(!report)return;
  let search='',phase='';
  const normalize=value=>value.trim().toLocaleLowerCase().replaceAll('ё','е');
  function filter(){
    const tools=document.querySelector('#author-report .author-tools');
    if(!tools)return;
    tools.hidden=false;
    const input=tools.querySelector('input'), select=tools.querySelector('select');
    if(input.value!==search)input.value=search;
    if(select.value!==phase)select.value=phase;
    const needle=normalize(search);
    let count=0;
    for(const row of document.querySelectorAll('#author-report [data-phase]')){
      const status=row.dataset.phase;
      const match=!phase || (phase==='other'?!['published','draft','archived','pending_review'].includes(status):phase===status);
      row.hidden=!match || !normalize(row.querySelector('h2').textContent).includes(needle);
      if(!row.hidden)count++;
    }
    const label=count?(needle || phase?'Найдено · '+count:''):'Ничего не найдено. Измените поиск или статус.';
    const output=tools.querySelector('[role=status]');
    if(output.textContent!==label)output.textContent=label;
  }
  document.addEventListener('input',e=>{
    if(e.target.matches('.author-tools input'))search=e.target.value;
    else if(e.target.matches('.author-tools select'))phase=e.target.value;
    else return;
    filter();
  });
  document.addEventListener('click',e=>{
    if(!e.target.closest('.author-range details'))document.querySelector('.author-range details')?.removeAttribute('open');
  });
  document.addEventListener('keydown',e=>{
    if(e.key==='Escape')document.querySelector('.author-range details')?.removeAttribute('open');
  });
  document.addEventListener('htmx:after:swap',filter);
  document.addEventListener('htmx:afterSwap',filter);
  filter();
})();
