import {closeHistory} from '@tiptap/pm/history';
import {composeTools,formAction,moduleRef,magicPaste} from './compose-tools.mjs';
import {picker,shortcuts} from './symbols.mjs';
import {Editor} from '@tiptap/core';
import StarterKit from '@tiptap/starter-kit';
import {Markdown} from '@tiptap/markdown';
import {TableKit,Table} from '@tiptap/extension-table';
import Image from '@tiptap/extension-image';
import Link from '@tiptap/extension-link';
import CodeBlock from '@tiptap/extension-code-block-lowlight';
import {createLowlight} from 'lowlight';
import php from 'highlight.js/lib/languages/php';
import xml from 'highlight.js/lib/languages/xml';
import sql from 'highlight.js/lib/languages/sql';
import twig from 'highlight.js/lib/languages/twig';
import javascript from 'highlight.js/lib/languages/javascript';
const lowlight=createLowlight({php,xml,sql,twig,javascript});
const titledLink = Link.extend({
  addAttributes(){return {...this.parent?.(),title:{default:null}}}
});
const local = url => /^\/(?:media\/images|static\/products)\/[a-z0-9_-]+\.avif$/i.test(url);
const safeImage = Image.extend({
  renderHTML({HTMLAttributes:a}){
    return local(a.src) ? ['img',{src:a.src,alt:a.alt||'',loading:'lazy'}] : ['span',{},a.alt||'Изображение'];
  }
});
function validLink(value) {
  try {return /^https?:\/\//i.test(value) && !!new URL(value).hostname && !/[\s<>]/.test(value)}
  catch {return false}
}
function node(tag,cls='',text=''){
  const n=document.createElement(tag);
  if(cls)n.className=cls;
  n.textContent=text;
  return n;
}
function button(label,title,run){
  const b=node('button','',label);
  b.type='button'; b.title=title; b.setAttribute('aria-label',title);
  b.addEventListener('mousedown',e=>e.preventDefault());
  b.addEventListener('click',run);
  return b;
}
function popAt(el,x,y){
  el.hidden=false;
  el.style.left=Math.max(9,Math.min(innerWidth-el.offsetWidth-9,x))+'px';
  el.style.top=Math.max(6, y > el.offsetHeight+12 ? y-el.offsetHeight-8 : Math.min(innerHeight-el.offsetHeight-6,y+28))+'px';
}
// Preserve unsupported documents verbatim until the author explicitly chooses conversion.
function unsupported(value,html){
  if (!html) {
    // The rich editor cannot round-trip these extensions. Preserve the
    // original text for editing, and use the publication renderer to preview.
    const md=value.replace(/```[^]*?```/g,'');
    return /<\/?[a-z][^>]*>|^ {0,3}\[.+?\]:|^---\s*\n.*?\n---/im.test(md)
      || /(?:^|\n)[ \t]*(?:>[ \t]*)*(?:\[!(?:NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]|(?:[-+*]|\d+[.)])\s+\[[ xX]\]|:\s+|~~~|#{4,6}\s|#\s)/i.test(md)
      || /==[^\n=]+==|\[\^|[~^][^\s~^][^\n~^]{0,255}[~^]|(?:^|\|)[ \t]*:?-{2,}:|(?:^|\|)[ \t]*:-{2,}/m.test(md.replaceAll('~~',''));
  }
  const box=document.createElement('template');
  box.innerHTML=value;
  return [...box.content.querySelectorAll('*')].some(el=>
    !el.matches('p,br,hr,h2,h3,ul,li,ol,code,pre,blockquote,strong,b,em,i,s,del,a,table,thead,tbody,tr,th,td,img') ||
    el.matches('img') && !local(el.getAttribute('src')) ||
    el.matches('a') && !validLink(el.getAttribute('href')) ||
    [...el.attributes].some(a=>!['src','alt','href','title','rel','target','loading','start','rowspan','colspan'].includes(a.name) && !(el.matches('code') && a.name==='class')));
}
const utf8=new TextEncoder();
const to64=bytes=>btoa(Array.from(bytes,b=>String.fromCharCode(b)).join(''));
const from64=s=>Uint8Array.from(atob(s),x=>x.charCodeAt(0));
// Recovery is opt-in. The session key is never written to browser storage.
async function recovery(field,hex,notice,signal) {
  if(!hex || !crypto.subtle || !['post-text','product-html','doc-html','news-markdown'].includes(field.id))return;
  const secret=Uint8Array.from(hex.match(/../g),b=>parseInt(b,16));
  const key=await crypto.subtle.importKey('raw',secret,'AES-GCM',false,['encrypt','decrypt']);
  const context=utf8.encode(JSON.stringify([location.pathname,location.search,formAction(field.form),field.id,field.defaultValue]));
  const slot='miro-edit:'+to64(new Uint8Array(await crypto.subtle.digest('SHA-256',context)));
  const ttl=12*3600*1000;
  let timer,revision=0;
  try {
    for(const k of Object.keys(sessionStorage))if(k.startsWith('miro-edit:') && +sessionStorage[k].split('.')[0]<Date.now())sessionStorage.removeItem(k);
    const saved=sessionStorage.getItem(slot);
    if(saved){
      const [expiry,iv,body]=saved.split('.');
      const raw=await crypto.subtle.decrypt({name:'AES-GCM',iv:from64(iv),additionalData:context},key,from64(body));
      const draft=new TextDecoder().decode(raw);
      if(!signal.aborted && +expiry>Date.now() && draft!==field.value && field.value===field.defaultValue){
        notice.append('Найдена копия текста ',button('Восстановить','Вернуть текст из этой вкладки',()=>{
          notice.replaceChildren();field.value=draft;field.dispatchEvent(new Event('input',{bubbles:true}));
        }),button('Удалить','Удалить сохранённую копию',()=>{sessionStorage.removeItem(slot);notice.replaceChildren()}));
      }
    }
  } catch { /* Invalid, expired or unavailable storage. Never fall back to plaintext. */ }
  async function save(){
    const seq=++revision, value=field.value;
    if(value===field.defaultValue || !value) { sessionStorage.removeItem(slot);return; }
    const iv=crypto.getRandomValues(new Uint8Array(12));
    const data=await crypto.subtle.encrypt({name:'AES-GCM',iv,additionalData:context},key,utf8.encode(value));
    if(seq===revision && !signal.aborted) sessionStorage.setItem(slot,[Date.now()+ttl,to64(iv),to64(new Uint8Array(data))].join('.'));
  }
  field.addEventListener('input',()=>{
    notice.replaceChildren();clearTimeout(timer);timer=setTimeout(()=>save().catch(()=>{}),700);
  },{signal});
  signal.addEventListener('abort',()=>clearTimeout(timer));
}
export function mount(field,key,url){
  const compact=field.dataset.editorKind==='compact',dm=field.form?.hasAttribute('data-thread-compose');
  const form=field.form;
  if (!form) return;
  const label=field.labels?.[0], parent=field.closest('label')||field;
  const wrap=node('div','mw'+(compact?' mw-compact':''));
  const bar=node('div','mw-bar'), row=node('div','mw-row'), area=node('div'), pop=node('div','mw-pop'), menus=node('div','mw-pop mw-commands');
  const foot=node('div','mw-foot'), notice=node('div'), restore=node('div');
  const controller=new AbortController(), {signal}=controller;
  const upload=field.id && [...document.querySelectorAll('[data-media-target]')].find(el=>el.dataset.mediaTarget===field.id);
  notice.setAttribute('role','status');
  bar.setAttribute('role','group');bar.setAttribute('aria-label','Форматирование');
  pop.hidden=menus.hidden=true;
  wrap.append(restore,bar,row,area,pop,menus,notice,foot);
  parent.after(wrap);
  const title=label?.childNodes[0]?.textContent.trim() || field.placeholder || 'Текст';
  const html=()=>field.dataset.editorKind==='html';
  const active=document.activeElement===field;
  let source=unsupported(field.value,html()) || active && !!field.value, syncing=false, current=field.value;
  let slash=null, selected=0;
  const state=[];
  const chain=()=>editor.chain().focus();
  function hide(){pop.hidden=menus.hidden=true;slash=null}
  function insertImage(src,alt){
    if(source || !local(src))return false;
    return chain().setImage({src,alt}).run();
  }
  function link(){
    pop.hidden=true;
    const url=node('input');url.type='url';url.placeholder='https://…';url.setAttribute('aria-label','Адрес ссылки');
    url.value=editor.getAttributes('link').href||'';
    const close=()=>{row.replaceChildren();editor.commands.focus()};
    const apply=()=>{
      const href=url.value.trim();
      if(!validLink(href)){url.setCustomValidity('Укажите полный адрес с https:// или http://');url.reportValidity();return}
      if(editor.state.selection.empty && !editor.isActive('link'))
        chain().insertContent({type:'text',text:href,marks:[{type:'link',attrs:{href}}]}).run();
      else chain().extendMarkRange('link').setLink({href}).run();
      close();
    };
    url.oninput=()=>url.setCustomValidity('');
    url.onkeydown=e=>{if(e.key==='Enter'||e.key==='Escape'){e.preventDefault();e.key==='Enter'?apply():close()}};
    row.replaceChildren(url,button('Применить','Добавить ссылку',apply),button('Убрать','Убрать ссылку',()=>{chain().extendMarkRange('link').unsetLink().run();close()}),button('×','Закрыть',close));
    url.focus();
  }
  function code(language){
    if(editor.isActive('codeBlock') && language) chain().updateAttributes('codeBlock',{language}).run();
    else chain().toggleCodeBlock({language:language||null}).run();
  }
  const commands=[
    ['B','Жирный',()=>chain().toggleBold().run(),'bold'],
    ['I','Курсив',()=>chain().toggleItalic().run(),'italic'],
    ['Ссылка','Ссылка',link,'link'],
    ['• ≡','Список',()=>chain().toggleBulletList().run(),'bulletList'],
    ['❞','Цитата',()=>chain().toggleBlockquote().run(),'blockquote'],
    ['‹/›','Код',()=>chain().toggleCode().run(),'code'],
  ];
  if(!compact)commands.push(
    ['H2','Заголовок',()=>chain().toggleHeading({level:2}).run(),'heading',{level:2}],
    ['H3','Подзаголовок',()=>chain().toggleHeading({level:3}).run(),'heading',{level:3}],
    ['1. ≡','Нумерованный список',()=>chain().toggleOrderedList().run(),'orderedList'],
    ['Блок кода','Код блоком',()=>code(),'codeBlock'],
    ['Таблица','Таблица',()=>chain().insertTable({rows:3,cols:2,withHeaderRow:true}).run(),'table'],
    ['―','Разделитель',()=>chain().setHorizontalRule().run()],
    ['↶','Отменить',()=>chain().undo().run()],['↷','Повторить',()=>chain().redo().run()]
  );
  if(upload) commands.push(['Фото','Изображение',()=>upload.querySelector('[data-media-start]').click()]);
  const symbol=text=>chain().command(({tr})=>{tr.insertText(text);return true}).run();
  function checks(){
    const {doc,selection,tr}=editor.state;
    const points=[];
    doc.nodesBetween(selection.from,selection.to,(n,pos)=>{
      if(!n.isTextblock || n.type.spec.code)return;
      const mark=at=>{
        if(at<=selection.to && !doc.textBetween(at,Math.min(doc.content.size,at+1)).startsWith('✅'))points.push(at);
      };
      mark(pos+1);
      n.forEach((child,off)=>{if(child.type.name==='hardBreak' && pos+2+off>=selection.from)mark(pos+2+off)});
      return false;
    });
    for(const pos of points.reverse())tr.insertText('✅ ',pos,pos);
    if(tr.docChanged)editor.view.dispatch(tr);
    editor.commands.focus();
  }
  const blocks=compact?[]:[['⚠️','Важно'],['💡','Совет'],['✅','Совместимость'],['🚀','Что нового']].map(([icon,title])=>[
    icon+' '+title,title,()=>chain().insertContent({type:'blockquote',content:[
      {type:'paragraph',content:[{type:'text',marks:[{type:'bold'}],text:icon+' '+title}]},
      {type:'paragraph'}
    ]}).run()
  ]);
  const menuItems=[...commands,...blocks,['✅','Галочки',checks],...['php','twig','xml','sql','javascript'].map(lang=>[lang,'Код '+lang,()=>code(lang)])];
  function add(container,item){
    const [text,title,run,type,attrs]=item;
    const b=button(text,title,run);
    if(type)state.push([b,type,attrs]);
    container.append(b);
  }
  for(const item of commands)add(bar,item);
  const face=picker({field,url,insert:symbol,checks,blocks,signal,node,button,focus:()=>editor.commands.focus()});
  bar.children[2].after(face);
  const more=button('Ещё','Другие команды',()=>{
    more.setAttribute('aria-expanded',String(bar.classList.toggle('mw-open')));
  });
  more.className='mw-more';more.setAttribute('aria-expanded','false');
  bar.append(more);
  for(const item of commands.slice(0,6))add(pop,item);
  function choose(i){
    const args=slash;
    if(!args)return;
    hide();
    editor.commands.deleteRange({from:args.from,to:args.to});
    args.choices[i][2]();
  }
  function keydown(view,e){
    if(e.isComposing)return false;
    if(e.key==='Tab' || e.key==='Escape'){
      const key=new KeyboardEvent('keydown',{key:e.key,shiftKey:e.shiftKey,cancelable:true});
      if(!field.dispatchEvent(key)){e.preventDefault();return true}
    }
    if(e.key==='Escape'){hide();return false}
    if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){e.preventDefault();link();return true}
    if(slash && ['ArrowDown','ArrowUp','Enter'].includes(e.key)){
      e.preventDefault();
      if(e.key==='Enter')choose(selected);
      else {
        const n=slash.choices.length;
        selected=(selected+(e.key==='ArrowDown'?1:-1)+n)%n;
        [...menus.children].forEach((el,i)=>el.classList.toggle('mw-current',i===selected));
        menus.children[selected].scrollIntoView({block:'nearest'});
      }
      return true;
    }
    return false;
  }
  function refresh(){
    if(source)return;
    const {from,to,empty,$from}=editor.state.selection;
    for(const [el,type,attrs] of state)el.setAttribute('aria-pressed',String(editor.isActive(type,attrs)));
    if(!compact){
      toolbar.hidden=!editor.isActive('table');
      language.hidden=!editor.isActive('codeBlock');
      language.value=editor.getAttributes("codeBlock").language||"";
    }
    hide();
    if(!editor.isFocused)return;
    if(!empty){
      const sel=getSelection();
      if(sel?.rangeCount && area.contains(sel.anchorNode)){
        const rect=sel.getRangeAt(0).getBoundingClientRect();
        if(rect.top-bar.getBoundingClientRect().bottom>70 || bar.getBoundingClientRect().bottom<0) popAt(pop,rect.left,rect.top);
      }
    } else if(!editor.isActive('codeBlock')){
      const text=$from.parent.textBetween(0,$from.parentOffset);
      const emoji=!editor.isActive('code') && text.match(/(?:^|\s):([а-яёa-z0-9_-]{2,24})$/i);
      const match=text.match(/^\/([а-яёa-z0-9-]{0,20})$/i);
      if(!match && !emoji)return;
      const choices=emoji?shortcuts(emoji[1],symbol):menuItems.filter(x=>
        x[1].toLowerCase().includes(match[1].toLowerCase()) ||
        (x[3]==='codeBlock' && 'code'.startsWith(match[1].toLowerCase())));
      if(!choices.length)return;
      slash={from:from-(emoji?emoji[1].length+1:match[0].length),to,choices};selected=0;
      menus.replaceChildren(...choices.map((item,i)=>button(item[1],item[1],()=>choose(i))));
      menus.children[0].className='mw-current';
      const box=editor.view.coordsAtPos(from);
      popAt(menus,box.left,box.top);
    }
  }
  const toolbar=node('div','mw-row'), language=node('select');
  bar.after(toolbar,language);
  language.setAttribute('aria-label','Язык кода');
  for(const name of ['','php','twig','xml','sql','javascript'])language.add(new Option(name||'Без подсветки',name));
  language.onchange=()=>chain().updateAttributes('codeBlock',{language:language.value||null}).run();
  toolbar.hidden=language.hidden=true;
  for(const [text,cmd] of [['+ Строка','addRowAfter'],['+ Столбец','addColumnAfter'],['Удалить строку','deleteRow'],['Удалить столбец','deleteColumn'],['Удалить таблицу','deleteTable']])
    toolbar.append(button(text,text,()=>chain()[cmd]().run()));
  function files(e){
    const files=(e.clipboardData||e.dataTransfer)?.files;
    if(!files?.length)return false;
    e.preventDefault();
    if(upload && files.length===1 && files[0].type.startsWith('image/'))
      upload.dispatchEvent(new CustomEvent('miro-image',{detail:files[0]}));
    else notice.textContent=upload?'Вставьте одно изображение.':'Вставка файлов в текст здесь недоступна.';
    return true;
  }
  function clean(markup){
    const box=document.createElement('template');
    box.innerHTML=markup;
    for(const el of box.content.querySelectorAll('*')){
      if(el.matches('script,style,svg,iframe,img,object,embed,video,audio,form,link,meta,template')){el.remove();continue}
      for(const a of [...el.attributes])
        if(!(el.matches('a') && a.name==='href' && validLink(a.value)))el.removeAttribute(a.name);
    }
    return box.innerHTML;
  }
  const editor=new Editor({
    element:area,injectCSS:false,extensions:[moduleRef,...dm?[ghost,screenNode(field)]:[],
      StarterKit.configure({link:false,codeBlock:false,underline:false,heading:compact?false:{levels:[2,3]},horizontalRule:compact?false:{}}),
      titledLink.configure({openOnClick:false,autolink:false,linkOnPaste:false,isAllowedUri:validLink}),
      CodeBlock.configure({lowlight}),Markdown.configure({markedOptions:{gfm:true,breaks:true}}),
      ...compact?[]:[TableKit.configure({table:false}),Table.extend({renderHTML(){return ['table',['tbody',0]]}}),safeImage]
    ],
    editorProps:{
      attributes:{class:'mw-doc','aria-label':title,role:'textbox','aria-multiline':'true'},
      handleKeyDown:keydown,transformPastedHTML:clean,
      handlePaste(view,e){
        if(files(e))return true;
        const href=e.clipboardData?.getData('text/plain').trim();
        if(view.state.selection.empty&&href&&magicPaste(editor,href))return true;
        if(!view.state.selection.empty && validLink(href))return editor.commands.setLink({href});
        return false;
      },
      handleDrop(view,e){return files(e)}
    }
  });
  const result=asHtml=>editor.isEmpty?'':asHtml?editor.getHTML():editor.getMarkdown();
  function write(value){
    syncing=true;
    try{
      field.value=current=value;
      field.dispatchEvent(new Event('input',{bubbles:true}));
    }finally{syncing=false}
  }
  editor.on('update',()=>{
    if(syncing||source)return;
    const value=result(html());
    write(value);
    if(field.maxLength>0){
      const over=value.length-field.maxLength;
      field.setCustomValidity(over>0?'Сократите текст на '+over+' симв.':'');
      notice.textContent=over>0?field.validationMessage:'';
    }
    refresh();
  });
  editor.on('selectionUpdate',()=>{
    if(syncing||source)return;
    const {from,to}=editor.state.selection;
    const text=editor.state.doc.textBetween(from,to);
    const prefix=editor.state.doc.textBetween(0,from,'\n');
    const pos=text?field.value.indexOf(text):-1;
    if(pos>=0)field.setSelectionRange(pos,pos+text.length);
    else {
      const cursor=current.startsWith(prefix)?prefix.length:current.length;
      field.setSelectionRange(cursor,cursor);
    }
    refresh();
  });
  if(field.placeholder)editor.view.dom.dataset.placeholder=field.placeholder;
  function empty(){editor.view.dom.classList.toggle('mw-empty',editor.isEmpty)}
  editor.on('update',empty);
  const toggle=button('','Режим редактирования',()=>{
    if(source && unsupported(field.value,html())){
      notice.textContent='В тексте есть особая разметка. Чтобы сохранить её, продолжайте в исходном режиме.';
      field.focus();return;
    }
    show(!source);
    if(source)field.focus();else editor.commands.focus();
  });
  toggle.className='mw-source';bar.append(toggle);
  if(!compact)foot.textContent='/ команды · :огонь эмодзи · Ctrl + K ссылка';
  function show(raw){
    if(field.maxLength>0 && field.value.length<=field.maxLength)field.setCustomValidity('');
    source=raw;
    current=field.value;
    hide();row.replaceChildren();notice.textContent='';
    if(!source){
      syncing=true;
      try{editor.commands.setContent(current,{emitUpdate:false,contentType:html()?'html':'markdown'})}
      catch{source=true}
      finally{syncing=false}
    }
    empty();
    field.hidden=!source;
    area.hidden=source;
    toolbar.hidden=language.hidden=true;
    toggle.textContent=source?'Визуально':html()?'HTML':'Markdown';
    wrap.toggleAttribute('data-source',source);
    if(source && unsupported(current,html()))notice.textContent='Открыт исходный текст для сохранения разметки.';
    refresh();
  }
  composeTools({editor,field,wrap,foot,signal,node,button,insert:symbol,menuItems,hide});
  field.dataset.enhanced='';
  show(source);
  if(active && !source)editor.commands.focus();
  field.miro={
    focus(){if(source)field.focus();else editor.commands.focus()},
    atEnd(){return !source && editor.isFocused && editor.state.selection.empty &&
      editor.state.selection.to===editor.state.doc.content.size-1},
    ghost(text){
      if(!dm||source||editor.isDestroyed)return false;
      if(text&&!this.atEnd())return false;
      if(ghostKey.getState(editor.state)||text)editor.view.dispatch(editor.state.tr.setMeta(ghostKey,text).setMeta('addToHistory',false));
      return true
    },
    insertScreen(draft){
      if(!dm||source||editor.isActive('codeBlock')||editor.isActive('code'))return false;
      field.screenDraft=draft;
      return editor.chain().focus().insertContent([{type:'privateScreen',attrs:{id:draft.id}},{type:'text',text:' '}]).run()
    },
    editableRange(){
      if(!dm)return null;
      const raw=source, value=field.value, doc=editor.state.doc;
      const sel=editor.state.selection;
      const partial=raw?field.selectionStart!==field.selectionEnd:!sel.empty&&!sel.node;
      const start=partial?(raw?field.selectionStart:sel.from):0;
      const end=partial?(raw?field.selectionEnd:sel.to):(raw?value.length:doc.content.size);
      const slots=[];
      let gap='';
      const anchors=[];
      function collect(text,pos,marks=[]){
        const left=Math.max(0,start-pos),right=Math.min(text.length,end-pos);
        if(left>=right)return;
        const fragment=text.slice(left,right),body=fragment.trim();
        if(!body){gap+=fragment;return}
        const from=pos+left+fragment.indexOf(body);
        const prefix=gap+fragment.slice(0,fragment.indexOf(body));
        slots.push({from,to:from+body.length,body,marks,prefix:slots.length?prefix:''});
        gap=fragment.slice(fragment.indexOf(body)+body.length)
      }
      // Only text positions enter the request. Non-text nodes stay in the document.
      function scan(text,pos,marks,pattern){
        let offset=0;
        for(const m of text.matchAll(pattern)){
          collect(text.slice(offset,m.index),pos+offset,marks);
          gap+=m[0].includes('\n')?'\n':' … ';
          offset=m.index+m[0].length
        }
        collect(text.slice(offset),pos+offset,marks)
      }
      if(raw){
        scan(value,0,[],/^```[^]*?^```[^\n]*|`[^`\n]*`|\[\[screen-[^\]]+\]\]|!?\[[^\]\n]*\]\([^\n]*?\)|https?:\/\/[^\s]+|<[^>]+>|^[ \t]*(?:[-+*>]|\d+\.)[ \t]+|\*+|~~|__|\r?\n/gim)
      }else{
        doc.nodesBetween(start,end,(n,pos)=>{
          if(n.type.name==='privateScreen'||n.type.name==='moduleRef'){
            anchors.push({index:slots.length,label:tr(n.type.name==='privateScreen'?'Скриншот':'Модуль')});
            gap='';return false
          }
          if(n.type.spec.code||n.marks.some(m=>m.type.spec.code||m.attrs.title==='module-video')){
            gap+=' … ';return false
          }
          if(n.isText)scan(n.text,pos,n.marks,/https?:\/\/[^\s]+|\r?\n/gi);
          else if(n.isTextblock||n.type.name==='hardBreak')gap='\n\n';
          else if(n.isAtom){gap='\n⋯\n';return false}
        })
      }
      if(!slots.length)return false;
      const parts=slots.map(s=>s.body);
      const valid=()=>!editor.isDestroyed&&source===raw&&field.value===value&&(raw||editor.state.doc.eq(doc));
      return {parts,anchors,valid,text:parts.join(''),prefixes:slots.map(s=>s.prefix),
        apply(next){
          if(!valid()||next.length!==slots.length)return false;
          let result=value;
          const tr=raw?null:closeHistory(editor.state.tr);
          for(let i=slots.length-1;i>=0;i--){
            const {from,to,marks,body}=slots[i];
            if(next[i]===body)continue;
            if(raw)result=result.slice(0,from)+next[i]+result.slice(to);
            else tr.replaceWith(from,to,editor.schema.text(next[i],marks))
          }
          if(!raw)result=editor.storage.markdown.manager.serialize(tr.doc.toJSON());
          if(field.maxLength>0&&result.length>field.maxLength)return false;
          if(raw){
            field.setRangeText(result,0,value.length,'preserve');
            field.dispatchEvent(new Event('input',{bubbles:true}));field.focus()
          }else{
            editor.view.dispatch(tr);editor.view.dispatch(closeHistory(editor.state.tr));editor.view.focus()
          }
          return true
        }}
    },
    insertText(text){return !source && symbol(text)},
    insertImage,
    video(url){
      if(source||!validLink(url))return false;
      return chain().insertContent({type:'paragraph',content:[{type:'text',text:url,marks:[{type:'link',attrs:{href:url,title:'module-video'}}]}]}).run();
    },
    format(kind){
      if(!source)write(result(kind==='html'));
      field.dataset.editorKind=kind;
      show(source);
    }
  };
  if(dm){
    const controls=form.querySelector('[data-writing-controls]');
    if(controls)wrap.append(controls);
    const tools=wrap.querySelector('.mw-actions');
    const attach=form.querySelector('.dm-clip');
    if(attach)tools?.prepend(attach);
    if(tools)toggle.before(tools);
    editor.on('selectionUpdate',()=>{if(!syncing)field.dispatchEvent(new Event('miro:caret'))});
    editor.on('blur',()=>field.dispatchEvent(new Event('miro:blur')));
    form.dispatchEvent(new Event('miro:ready'))
  }
  field.addEventListener('input',()=>{
    if(!syncing && field.maxLength>0)field.setCustomValidity(field.value.length>field.maxLength?"Сократите текст":"");
    if(!syncing && !source && current!==field.value)show(unsupported(field.value,html()));
  },{signal});
  field.addEventListener('invalid',()=>{
    if(field.hidden){
      show(true);
      requestAnimationFrame(()=>{if(!field.value){show(false);editor.commands.focus();notice.textContent=field.validationMessage}});
    }
  },{signal});
  form.addEventListener('reset',()=>setTimeout(()=>{if(!signal.aborted)show(unsupported(field.value,html()))},0),{signal});
  document.addEventListener('pointerdown',e=>{if(!wrap.contains(e.target))hide()},{signal});
  window.addEventListener('resize',hide,{signal});
  window.addEventListener('scroll',hide,{signal});
  recovery(field,key,restore,signal).catch(()=>{});
  return ()=>{controller.abort();editor.destroy();wrap.remove();field.hidden=false;delete field.miro;delete field.dataset.enhanced};
}
import {Extension,Node as TiptapNode} from '@tiptap/core';
import {Plugin,PluginKey} from '@tiptap/pm/state';
import {Decoration,DecorationSet} from '@tiptap/pm/view';
const ghostKey=new PluginKey('miro-completion');
const tr=k=>window.miroCards?.tr(k)||k;
const ghost=Extension.create({
 name:'draftCompletion',
 addProseMirrorPlugins(){
  return [new Plugin({
   key:ghostKey,
   state:{
    init:()=>null,
    apply(transaction,old){
     if(transaction.docChanged||transaction.selectionSet)return null;
     return transaction.getMeta(ghostKey)??old
    }
   },
   props:{decorations(state){
     const text=ghostKey.getState(state);
     if(!text)return null;
     return DecorationSet.create(state.doc,[Decoration.widget(state.selection.from,()=>{
       const hint=node('span','mw-ghost',text);
       hint.setAttribute('aria-hidden','true');
       const keys=node('span','mw-keys');
       for(const [key,event,title] of [['Tab','miro:accept','Принять'],['Esc','miro:reject','Отклонить']]){
         const k=node('kbd','',key);k.title=tr(title);
         k.addEventListener('pointerdown',e=>{e.preventDefault();e.stopPropagation();hint.closest('.mw')?.parentElement?.querySelector('#message-body')?.dispatchEvent(new Event(event))});
         keys.append(k)
       }
       hint.append(keys);return hint
     },{side:1,ignoreSelection:true})])
   }}
  })]
 }
});
const shotToken=id=>'[[screen-'+id+']]';
function screenNode(field){
 return TiptapNode.create({
  name:'privateScreen',atom:true,inline:true,group:'inline',selectable:true,
  addAttributes:()=>({id:{default:null}}),
  renderHTML:({node:n})=>['span',{},shotToken(n.attrs.id)],
  renderMarkdown:n=>shotToken(n.attrs.id),
  markdownTokenizer:{name:'privateScreen',level:'inline',start:s=>s.indexOf('[[screen-'),tokenize(s){
    const m=s.match(/^\[\[screen-([a-f0-9-]{36})\]\]/);
    if(m&&field.screenDraft?.id===m[1])return {type:'privateScreen',raw:m[0],id:m[1]}
  }},
  parseMarkdown:(token,helpers)=>helpers.createNode('privateScreen',{id:token.id}),
  addNodeView(){return ({node:n,editor,getPos})=>{
    const draft=field.screenDraft,dom=node('span','mw-screen');
    dom.contentEditable='false';
    let dispose;
    if(draft?.id===n.attrs.id){
     const preview=button('',tr('Увеличить изображение'),()=>openShot(preview,img));
     preview.className='mw-shot-preview';
     const img=node('img'),label=node('small'),overlay=node('span','mw-shot-status');
     img.alt=tr('Скриншот');
     overlay.setAttribute('role','status');
     preview.append(img);
     dom.append(preview,label,overlay);
     const render=()=>{
       if(img.src!==draft.url)img.src=draft.url;
       dom.dataset.state=draft.state;
       const ready=draft.state==='ready';
       label.hidden=!ready;overlay.hidden=ready;
       preview.disabled=!ready;
       overlay.replaceChildren();
       if(ready)label.textContent='AVIF · '+Math.ceil(draft.size/1024)+' KB';
       else if(draft.state==='pending'){
         const message=tr('Готовим изображение…');
         const progress=node('progress');
         progress.setAttribute('aria-label',message);
         overlay.append(node('span','',message),progress)
       }else{
         const retry=button(tr('Повторить попытку'),tr('Повторить попытку'),draft.retry);
         retry.className='mw-shot-retry';
         overlay.append(retry)
       }
     };
     render();
     draft.events.addEventListener('change',render);
     dispose=()=>draft.events.removeEventListener('change',render)
    }else dom.append(tr('Неподходящий файл'));
    const remove=button('×',tr('Удалить изображение'),()=>{
     const from=getPos();if(from!=null)editor.chain().focus().deleteRange({from,to:from+1}).run()
    });
    remove.className='mw-shot-remove';dom.append(remove);
    return {dom,destroy:()=>dispose?.(),stopEvent:e=>!!e.target.closest('button'),ignoreMutation:()=>true}
  }}
 })
}

function openShot(trigger,thumbnail){
 const dialog=node('dialog','mw-shot-viewer'),frame=node('div','mw-shot-frame'),img=node('img');
 dialog.setAttribute('aria-label',tr('Предпросмотр изображения'));
 const close=button('×',tr('Закрыть'),()=>dialog.close());
 const fits=thumbnail.naturalWidth<=innerWidth*.95&&thumbnail.naturalHeight<=innerHeight-96;
 const scale=fits?'200%':'100%';
 const zoom=button(scale,tr('Увеличить изображение'),toggle);
 if(fits)img.width=2*thumbnail.naturalWidth;
 function toggle(){
   const enlarged=frame.classList.toggle('mw-shot-full');
   zoom.textContent=enlarged?'−':scale;
   zoom.setAttribute('aria-pressed',String(enlarged));
   frame.scrollTo(0,0)
 }
 img.alt=thumbnail.alt;img.src=thumbnail.src;img.decoding='sync';
 img.addEventListener('click',toggle);
 frame.append(img);
 dialog.append(frame,zoom,close);
 dialog.addEventListener('click',e=>{if(e.target===dialog||e.target===frame)dialog.close()});
 dialog.addEventListener('close',()=>{
   dialog.remove();
   if(trigger.isConnected)trigger.focus({preventScroll:true})
 },{once:true});
 document.body.append(dialog);
 dialog.showModal();close.focus({preventScroll:true})
}
