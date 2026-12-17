const core=`✅ галочка готово сделано выполнено check done
👍 отлично лайк like thumb
🙂 улыбка smile
😊 радость спасибо smile
😄 смех радость laugh
😂 смех слёзы lol laugh
🤔 думаю вопрос think
🥲 слезинка tears
😢 грусть слёзы cry
🙏 просьба спасибо please thanks
🤝 договорились handshake
👌 хорошо ok
❤️ сердце love heart
🔥 огонь fire
⭐ звезда звездочка star
🎉 праздник поздравляю party
🎆 фейерверк fireworks
👏 аплодисменты clap
❌ ошибка нет cross
⚠️ внимание важно warning
💡 совет идея idea
🚀 запуск ракета rocket
🔧 настройка ремонт wrench
⚡ скорость молния lightning
🛡️ защита щит shield
📌 важно закрепить pin
ℹ️ информация info
⛔ запрещено stop
🔍 поиск search
📝 заметка note
🐛 ошибка баг bug
🛠️ инструменты tools
📋 список задачи list
⏱️ время timer
💰 деньги оплата money
💵 пачка денег доллар банкноты banknote cash
🎯 цель target
✨ новое sparkle
📢 объявление news
🆕 новинка new
🎁 подарок gift
🏆 победа cup
💙 синее сердце heart
💯 сто hundred
🟢 зеленый круг green
🔴 красный круг red
🟡 желтый круг yellow
✔️ отметка check
💎 ценность diamond
🔒 безопасность lock
📦 пакет box
🧩 модуль puzzle
🔌 подключение plug
🔄 обновить refresh
📖 инструкция book
📎 файл clip
📥 скачать download
📤 загрузить upload
👉 вправо right
👇 вниз down`.split('\n').map(line=>{const [glyph,...words]=line.split(' ');return [glyph,words.join(' '),'',-1]});
const signs=['→ ← ↗ ↘ ⇒ ⇔ ↑ ↓','• ◦ ▪ ◆ ★ ☆ ✓ ✕','₽ $ € ₸ ₴ ¥ £','© ® ™ §','« » „ “ — … №','× ÷ ± ≈ ≠ ≥ ≤'].flatMap((set,i)=>set.split(' ').map(g=>[g,['Стрелки arrows','Маркеры bullets','Валюты currency','Правовые знаки copyright','Типографика typography','Математика math'][i],g==='₽'?'рубль rub':'',-2]));
const presets={
 dm:'✅ 👍 🙏 🤝 🙂 😊 🤔 👌 ❤️ 😂 🔧 ⏱️',
 review:'⭐ 🔥 ❤️ 👍 👏 🎉 💯 🏆 ✅ 😊 🙂 🤝',
 reply:'🙏 🤝 😊 ❤️ 👍 💙 ✅ 🙂 🎉 👌 🤔 👏',
 exchange:'✅ 🤝 📋 ⏱️ 💰 🚀 🎯 🔧 👍 ⚠️ 📌 📎',
 docs:'📌 ℹ️ ⚠️ ⛔ ✅ 💡 🔍 📝 📖 👉 📥 📤',
 forum:'🤔 💡 🔥 👍 👀 🐛 🛠️ ✅ ⚠️ 🙏 📌 🔍',
 news:'🚀 🔥 🎉 ✨ 📢 🆕 🎁 ✅ ⭐ 🏆 💡 📌',
 product:'✅ ❌ ⚠️ 💡 🚀 🔧 ⚡ 🛡️ 🔒 🧩 📦 ⭐'
};
const names=['Эмоции','Люди','Оттенки','Природа','Еда','Путешествия','Досуг','Предметы','Знаки','Флаги','Тоны кожи'];
const fold=s=>s.toLowerCase().replaceAll('ё','е').trim();
let all=[...core,...signs], loaded=false;
const index=new Map(all.map(x=>[x[0],x]));
function matches(q){
  const words=fold(q).split(/\s+/);
  return all.filter(([g,label,tags])=>words.every(w=>fold(g+' '+label+' '+tags).includes(w)));
}
const recentKey='miro.symbols.v1';
function recent(){
  try{return sessionStorage.getItem(recentKey)?.split(' ').filter(g=>index.has(g)).slice(0,8)||[]}catch{return []}
}
function remember(g){
  try{sessionStorage.setItem(recentKey,[g,...recent().filter(x=>x!==g)].slice(0,8).join(' '))}catch{}
}
export function shortcuts(q,insert){
  return matches(q).slice(0,8).map(([g,label])=>[g,g+' '+label.split(' ').slice(0,4).join(' '),()=>{remember(g);insert(g)}]);
}
export function picker({field,url,insert,checks,blocks,signal,node,button,focus}){
  const kind=field.id==='message-body'?'dm':field.id==='doc-html'?'docs':field.id==='product-html'?'product':
    field.closest('[data-deal-chat-form]')?'exchange':field.name==='reply'?'reply':field.dataset.editorKind==='compact'?'review':
    field.id==='post-text'||field.id==='news-markdown'?'news':'forum';
  const trigger=button('','Эмодзи и символы',open);
  const ns='http://www.w3.org/2000/svg';
  const face=document.createElementNS(ns,'svg');
  face.setAttribute('viewBox','0 0 24 24');face.setAttribute('width','21');face.setAttribute('height','21');
  face.setAttribute('aria-hidden','true');
  const path=document.createElementNS(ns,'path');
  path.setAttribute('d','M21.5 12a9.5 9.5 0 1 1-19 0 9.5 9.5 0 1 1 19 0 M8.7 10v.4 M15.3 10v.4 M8 14a5 5 0 0 0 8 0');
  path.setAttribute('fill','none');path.setAttribute('stroke','currentColor');path.setAttribute('stroke-width','1.9');path.setAttribute('stroke-linecap','round');
  face.append(path);trigger.append(face);
  trigger.className='mw-face';trigger.setAttribute('aria-haspopup','dialog');
  let dialog;
  signal.addEventListener('abort',()=>dialog?.remove());
  function open(){
    if(dialog?.open)return;
    const d=dialog=node('dialog','ms-picker');
    d.setAttribute('aria-label','Эмодзи и символы');
    const header=node('div','ms-header'),search=node('input'),tabs=node('div','ms-tabs'),body=node('div','ms-body');
    search.type='search';search.placeholder='Поиск · огонь, smile, ₽';search.setAttribute('aria-label','Поиск эмодзи и символов');
    search.autocomplete='off';search.maxLength=50;search.autofocus=true;
    const close=()=>d.close();
    d.onclose=()=>{d.remove();if(!signal.aborted)focus()};
    d.onclick=e=>{if(e.target===d)close()};
    const layout=node('div','ms-layout');
    header.append(search,button('×','Закрыть',close));
    layout.append(header,tabs,body);d.append(layout);document.body.append(d);
    let mode='Частые',limit=80,error=false;
    const categories=['Частые','Деловые','Символы'];
    for(const name of categories)tabs.append(button(name,name,()=>{mode=name;search.value='';limit=80;paint()}));
    const select=node('select');
    select.setAttribute('aria-label','Раздел каталога');
    select.add(new Option('Ещё',''));
    names.forEach((name,i)=>{if(i!==2)select.add(new Option(name,name))});
    select.onchange=()=>{mode=select.value||'Частые';search.value='';limit=80;paint()};
    tabs.append(select);
    function group(title,glyphs){
      if(!glyphs.length)return;
      if(title)body.append(node('h3','',title));
      const grid=node('div','ms-grid');
      for(const g of glyphs){
        const label=loaded?index.get(g)?.[1]||g:g;
        const b=button(g,label===g?g:g+' '+label,()=>{close();remember(g);insert(g)});
        b.tabIndex=grid.children.length?-1:0;
        grid.append(b);
      }
      body.append(grid);
    }
    function paint(){
      const q=search.value.trim();
      select.value=q||categories.includes(mode)?'':mode;
      select.title=select.value||'Все категории';
      [...tabs.querySelectorAll('button')].forEach(b=>b.setAttribute('aria-pressed',String(!q&&b.textContent===mode)));
      body.replaceChildren();body.scrollTop=0;
      if(!q && mode==='Частые'){
        const preferred=presets[kind].split(' ');
        const first=[...preferred.slice(0,11),'💵','₽','$'];
        group('Под рукой',first);
        const tools=node('div','ms-tools');
        tools.append(button('✅ Отметить строки','Добавить галочки в начало выбранных строк',()=>{close();checks()}));
        for(const [text,title,run] of blocks)tools.append(button(text,title,()=>{close();run()}));
        group('Недавние',recent());
        group('Ещё эмоции',[...new Set([...preferred.slice(11),...'🔥 ⭐ ❤️ 🎉 🎆 😂 🥲 🙏 😄 😢 👏 🤝 💙 😊 👍 🙂'.split(' ')])].filter(g=>!first.includes(g)&&!recent().includes(g)));
        body.append(tools);
        return;
      }
      const list=q?matches(q):mode==='Символы'?signs:mode==='Деловые'?core.slice(18):all.filter(x=>x[3]===names.indexOf(mode));
      group('',list.slice(0,limit).map(x=>x[0]));
      if(list.length>limit)body.append(button('Показать ещё','Показать ещё',()=>{
        const pos=body.scrollTop;limit+=80;paint();body.scrollTop=pos;
      }));
      if(!list.length)body.append(node('p','',error?'Дополнительные символы недоступны':loaded?'Ничего не найдено':'Загрузка…'));
    }
    search.oninput=()=>{limit=80;paint()};
    d.onkeydown=e=>{
      if(e.isComposing)return;
      const cells=[...body.querySelectorAll('.ms-grid button')];
      const i=cells.indexOf(e.target);
      if(e.target===search && e.key==='Enter'){e.preventDefault();cells[0]?.click();return}
      if(e.target===search && e.key==='ArrowDown'){e.preventDefault();cells[0]?.focus();return}
      if(i<0||!['ArrowDown','ArrowUp','ArrowLeft','ArrowRight'].includes(e.key))return;
      e.preventDefault();
      const cols=getComputedStyle(e.target.parentNode).gridTemplateColumns.split(' ').length;
      const next=i+({ArrowDown:cols,ArrowUp:-cols,ArrowRight:1,ArrowLeft:-1})[e.key];
      if(next<0)search.focus();else cells[Math.min(next,cells.length-1)].focus();
    };
    paint();d.showModal();
    if(innerWidth>620){
      const r=trigger.getBoundingClientRect();
      d.style.left=Math.max(8,Math.min(innerWidth-d.offsetWidth-8,r.left))+'px';
      d.style.top=Math.max(8,Math.min(innerHeight-d.offsetHeight-8,r.bottom+6))+'px';
      search.focus();
    }
    if(!loaded && url)import(url).then(({default:data,signs:titles})=>{
      if(!loaded){
        for(const sign of signs)sign[1]=titles[sign[0]];
        for(const item of data){
          const prev=index.get(item[0]);
          if(prev)item[2]+=' '+prev[1];
          index.set(item[0],item);
        }
        all=[...index.values()];loaded=true;
      }
      for(const b of body.querySelectorAll('.ms-grid button')){
        const label=index.get(b.textContent)?.[1];
        if(label){b.title=b.textContent+' '+label;b.setAttribute('aria-label',b.title)}
      }
      if(d.open && !body.contains(document.activeElement) && (mode!=='Частые'||search.value))paint();
    }).catch(()=>{error=true;if(d.open)paint()});
  }
  return trigger;
}
