import labels from './writing-labels.json';
const lang=document.documentElement.lang.split('-')[0];
const tr=s=>labels[lang]?.[s]||s;
const reactions=__REACTIONS__;
const tools=[
 ['module','Модуль','M4 5h16v14H4z M4 10h16 M10 10v9'],
 ['templates','Шаблоны','M6 4h12v16H6z M9 9h6 M9 13h6 M9 17h3'],
 ['ai','Помощник ИИ','M10 4l2.4 6.6L19 13l-6.6 2.4L10 22l-2.4-6.6L1 13l6.6-2.4z M19 2v6 M16 5h6']
];
function icon(path){
 const ns='http://www.w3.org/2000/svg',svg=document.createElementNS(ns,'svg'),p=document.createElementNS(ns,'path');
 for(const [k,v] of Object.entries({viewBox:'0 0 24 24',width:18,height:18,fill:'none',stroke:'currentColor','stroke-width':1.7,'stroke-linejoin':'round','stroke-linecap':'round','aria-hidden':true}))svg.setAttribute(k,v);
 p.setAttribute('d',path);svg.append(p);return svg
}
// Submit buttons named "action" shadow form.action in the news editor.
export function formAction(form){
 return Reflect.get(HTMLFormElement.prototype,'action',form);
}
export function composeTools({editor,field,wrap,foot,signal,node,button,insert,menuItems,hide}){
 const form=field.form, thread=form.hasAttribute('data-thread-compose'), forum=field.hasAttribute('data-forum-textarea');
 const review=formAction(form).includes('/reviews'), product=['product-html','doc-html'].includes(field.id);
 if(!(thread||forum||review||product))return;
 const support=thread||forum||review;
 const notesOnly=thread&&!form.dataset.assistant;
 const strip=node('div','mw-quick'), actions=node('div','mw-actions');
 foot.before(strip);
 if(support){
   const deck=node('div','mw-reactions');
   deck.setAttribute('role','group');deck.setAttribute('aria-label',tr('Быстрые реакции'));
   for(const [glyph,title] of Object.entries(reactions[lang]||reactions.ru)){
     const b=button('',title,()=>insert(glyph));b.append(node('span','',glyph));deck.append(b)
   }
   strip.append(deck)
 }
 strip.append(actions);
 const panel=node('dialog','mw-tools'), head=node('header'), title=node('strong'), body=node('div','mw-tools-body');
 const close=button('×',tr('Закрыть'),()=>{panel.close();restore()});head.append(title,close);panel.append(head,body);document.body.append(panel);
 let job;
 const stop=()=>job?.abort();
 signal.addEventListener('abort',()=>{stop();panel.remove()},{once:true});
 function restore(){
   if(panel.open||signal.aborted||editor.isDestroyed||!editor.view.dom.isConnected)return;
   editor.view.focus()
 }
 panel.addEventListener('close',()=>{
   if(panel.open)return;
   stop();body.replaceChildren();restore()
 });
 panel.addEventListener('keydown',e=>{if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){e.preventDefault();panel.querySelector('input')?.select()}});
 panel.addEventListener('click',e=>{if(e.target===panel){panel.close();restore()}});
 const action=(key,fn)=>button(tr(key),tr(key),fn);
 function show(kind,label,trigger){
   panel.classList.toggle('mc-picker',kind==='module');
   stop();hide();job=new AbortController();
   title.textContent=tr(label);panel.setAttribute('aria-label',title.textContent);body.replaceChildren();
   const controller=job, initial=editor.state.doc, {from,to,empty}=editor.state.selection;
   const note=node('div','mw-feedback');note.setAttribute('role','status');
   function apply(run){
     if(!initial.eq(editor.state.doc)){note.textContent=tr('Текст изменился. Запустите ещё раз.');return}
     if(run())panel.close()
   }
   panel.showModal();
   if(kind==='module'){
     const input=node('input'), list=node('div','mc-results'),filters=node('div','mc-filters'), tip=node('footer'),count=node('small');
     title.replaceChildren(icon(tools[0][2]),node('span','',tr('Вставить модуль')),note);
     input.type='search';input.maxLength=80;input.placeholder=tr('Введите название модуля');input.setAttribute('aria-label',input.placeholder);
     tip.append(node('span','','✦  '+tr('Вставьте ссылку на модуль через Ctrl+V, чтобы создать карточку.')),count);
     const search=node('div','mc-query'),catalog=node('a','',tr('Открыть в каталоге')+' ↗');
     catalog.target='_blank';catalog.rel='noopener noreferrer';
     search.append(input,node('kbd','','Ctrl + K'),catalog);body.append(search,filters,list,tip);input.value=trigger?.q||'';input.focus();
     let timer,query,rows=[],visible=[],category='',active=0;
     function pick(r,format){
       if(!r)return;
       const start=trigger?.from??from;
       const prefix=start>1&&/\S$/.test(initial.textBetween(start-1,start,' '))?[{type:'text',text:' '}]:[];
       apply(()=>editor.chain().insertContentAt({from:start,to},[...prefix,content(r,format),{type:'text',text:' '}]).unsetLink().run())
     }
     function highlight(i,scroll){
       if(!visible.length)return;
       active=(i+visible.length)%visible.length;
       for(const [index,row] of [...list.children].entries())row.classList.toggle('is-current',active===index);
       if(scroll)list.children[active]?.scrollIntoView({block:'nearest'});
       input.setAttribute('aria-activedescendant',list.children[active].id)
     }
     function render(){
       filters.replaceChildren();list.replaceChildren();input.removeAttribute('aria-activedescendant');
       const groups=new Set(rows.map(r=>r.category).filter(Boolean));
       if(groups.size>1)for(const key of ['',...groups]){
         const b=button(key?key+' ('+rows.filter(r=>r.category===key).length+')':tr('Все результаты'),key||tr('Все результаты'),()=>{category=key;render();input.focus()});
         b.setAttribute('aria-pressed',String(category===key));filters.append(b)
       }
       visible=rows.filter(r=>!category||r.category===category);
       count.textContent=tr('Показано')+' '+visible.length+' / '+rows.length;
       note.textContent=rows.length?tr('Найдено')+' '+rows.length:tr('Ничего не найдено');
       for(const [i,r] of visible.entries()){
         const row=node('article','mc-row'),side=node('div','mc-side'),actions=node('div','mc-choice');
         row.id='mc-'+r.id;row.onpointerenter=()=>highlight(i,false);row.onfocusin=()=>highlight(i,false);
         row.onclick=e=>{if(!e.target.closest('button'))pick(r,'card')};
         for(const [mode,key] of [['card','Вставить карточкой'],['chip','Вставить в строку'],['link','Вставить ссылкой']]){
           const b=button(mode==='link'?'↗':tr(key),tr(key)+' · '+r.title,()=>pick(r,mode));
           b.dataset.format=mode;actions.append(b)
         }
         side.append(cards.cost(r),actions);row.append(cards.cover(r),cards.details(r),side);list.append(row)
       }
       list.scrollTop=0;highlight(0,false)
     }
     controller.signal.addEventListener('abort',()=>{clearTimeout(timer);query?.abort()});
     input.oninput=()=>{
       clearTimeout(timer);query?.abort();rows=[];category='';render();count.textContent='';
       const q=input.value.trim();
       catalog.href=cards.home+(lang==='ru'?'':'/'+lang)+'/catalog?'+new URLSearchParams({q});
       if(q.length===1){note.textContent=tr('Введите название модуля');return}
       note.textContent=tr('Поиск…');
       timer=setTimeout(async()=>{
         const request=query=new AbortController();
         try{
           const slug=cards.slug(q);
           const data=await cards.fetchRows(slug?{slug}:{q},request.signal);
           if(!request.signal.aborted){rows=data;render()}
         }catch{if(!request.signal.aborted)note.textContent=tr('Не удалось загрузить результаты')}
       },q?140:0)
     };
     input.onkeydown=e=>{
       if(e.key==='Escape'&&!e.isComposing){e.preventDefault();panel.close();restore();return}
       if(e.isComposing)return;
       if(e.key==='ArrowDown'||e.key==='ArrowUp'){e.preventDefault();highlight(active+(e.key==='ArrowDown'?1:-1),true)}
       if(e.key==='Enter'){e.preventDefault();pick(visible[active],e.shiftKey?'chip':e.altKey?'link':'card')}
     };
     input.oninput()
   }else if(kind==='templates'){
     const list=node('div','mw-options');
     for(const [name,text] of [['Уточнить версию','Пришлите, пожалуйста, версии OpenCart и PHP, а также версию модуля.'],['Запросить детали','Подскажите, после какого действия возникла ошибка? Если приложите скриншот, скройте пароли и личные данные.'],['Проверить исправление','Проверьте, пожалуйста, работу модуля после обновления и сообщите, всё ли работает как ожидалось.']]){
       const choice=action(name,()=>apply(()=>insert(tr(text))));choice.append(node('small','',tr(text)));list.append(choice)
     }
     body.append(note,list);list.firstChild.focus()
   }else if(kind==='ai'&&form.hasAttribute('data-seller-assist')){
     const section=form.closest('[data-module-title]');
     const latest=()=>Array.from(section.querySelectorAll('#thread-messages li[data-message-id]')).at(-1)?.dataset.messageId;
     const snapshot=latest(), retry=action('Повторить попытку',()=>show(kind,label));
     const context=node('div','mw-reply-context');
     context.append(node('strong','',section.dataset.moduleTitle),node('small','',tr('Помощник учитывает переписку за 30 дней')));
     body.append(context,note);
     note.textContent=tr('Подготовка ответа…');
     const draft=node('textarea','mw-reply-draft');
     draft.rows=8;draft.maxLength=2000;draft.setAttribute('aria-label',tr('Черновик ответа'));
     const stale=()=>{
       if(snapshot===latest()&&initial.eq(editor.state.doc))return false;
       note.textContent=tr('Текст изменился. Запустите ещё раз.');body.append(retry);return true
     };
     const use=action(editor.isEmpty?'Вставить':'Добавить в конец',()=>{
       if(stale())return;
       const text=draft.value.trim();
       if(!text){draft.focus();return}
       if([...field.value.trim()+text].length+(editor.isEmpty?0:2)>2000){note.textContent=tr('Слишком длинный текст');return}
       const blocks=text.split(/\n+/).map(line=>({type:'paragraph',content:[{type:'text',text:line}]}));
       apply(()=>editor.chain().insertContentAt(editor.isEmpty?{from:0,to:initial.content.size}:initial.content.size,blocks).focus('end').run())
     });
     use.className='mw-apply';
     async function generate(){
       try{
         const quote=form.querySelector('[data-quote-excerpt-input]')?.value||'';
         const text=initial.textBetween(0,initial.content.size,'\n','').trim();
         const response=await fetch(form.dataset.assistant,{method:'POST',signal:controller.signal,cache:'no-store',headers:{'Content-Type':'application/json'},body:JSON.stringify({operation:'draft_support',quote,text})});
         if(!response.ok)throw Error();
         const data=await response.json();
         if(controller.signal.aborted||stale())return;
         if(data.reason==='no_question'){note.textContent=tr('Нет сообщений покупателя');return}
         if(data.modules){
           context.firstChild.textContent=data.modules.map(m=>m.title).join(' · ')||tr('Нужно уточнить модуль');
           context.lastChild.textContent=(data.resumed?tr('После перерыва · сообщений'):tr('За 30 дней · сообщений'))+' · '+data.message_count
         }
         if(!data.text||data.engine!=='private')throw Error();
         // A model can echo the author's opening even when asked to continue.
         const continuation=text&&data.text.startsWith(text)&&/^\s/.test(data.text.slice(text.length))
           ?data.text.slice(text.length).trimStart():data.text;
         draft.value=continuation||data.text;
         const sources=node('div','mw-reply-links');
         if(data.sources.length){
           const base=new URL(section.dataset.moduleDocsUrl,location.href);
           const paths=data.modules?.map(m=>new URL('../'+encodeURIComponent(m.slug)+'/',base.href.replace(/\/?$/,'/')).pathname)||[base.pathname.replace(/\/$/,'')+'/'];
           sources.append(node('small','',tr('Документация для проверки')));
           for(const source of data.sources){
             const url=new URL(source.url);
             if(url.origin!==base.origin||!paths.some(path=>url.pathname.startsWith(path))||!/^https?:$/.test(url.protocol))continue;
             const link=node('a','',data.modules?.length>1?source.module+' · '+source.title:source.title);link.href=url.href;link.target='_blank';link.rel='noopener noreferrer';sources.append(link)
           }
         }else if(data.modules?.length) sources.append(node('small','',tr('Документация не опубликована')));
         note.textContent='';body.append(draft,sources,use);draft.setSelectionRange(0,0);draft.scrollTop=0
       }catch{
         if(controller.signal.aborted)return;
         note.textContent=tr('Не удалось получить предложение. Ваш текст сохранён.');body.append(retry)
       }
     }
     generate()
   }else{
     const text=notesOnly?'':(empty?editor.getText():initial.textBetween(from,to,'\n')).trim();
     const notes=node('textarea');
     notes.placeholder=tr(product?'Описание':'Введите тезисы ответа');notes.setAttribute('aria-label',notes.placeholder);notes.rows=4;notes.maxLength=4000;
     const useNotes=notesOnly||!text;
     let rich=false;
     if(empty)initial.descendants(n=>{if(n.type.name!=='paragraph'&&!n.isText||n.marks.length)rich=true});
     else if(!initial.resolve(from).sameParent(initial.resolve(to)))rich=true;
     const preview=node('div','mw-ai-preview'), options=node('div','mw-actions');
     const use=action('Применить',()=>apply(()=>{
       const content=preview.textContent.trim();
       if(!content||use.disabled)return false;
       if(useNotes)return editor.chain().insertContentAt({from,to},[{type:'text',text:content}]).run();
       if(append)return editor.chain().insertContentAt(to,[{type:'text',text:' '+content}]).run();
       if(empty)return editor.commands.setContent({type:'doc',content:content.split(/\n+/).map(line=>({type:'paragraph',content:line?[{type:'text',text:line}]:[]}))});
       return editor.commands.command(({tr})=>{tr.insertText(content,from,to);return true})
     }));
     let append=false;
     use.className='mw-apply';use.hidden=preview.hidden=true;
     body.append(node('small','',tr('В ИИ отправится только выделенный фрагмент или текст этого поля. Уберите секреты и личные данные.')),options,note,preview,use);
     if(useNotes){options.before(notes);notes.focus()}
     else if([...text].length>4000||rich){note.textContent=tr(rich?'Напишите или выделите текст':'Слишком длинный текст');return}
     for(const [operation,name] of useNotes?[[product?'improve':'reply',product?'Улучшить':'Сформулировать ответ']]:[['improve','Улучшить'],['shorten','Сократить'],['continue','Продолжить'],...product?[]:[['reply','Сформулировать ответ']]]){
       options.append(action(name,async()=>{
         const draft=useNotes?notes.value.trim():text;
         if(!draft){notes.focus();return}
         if(useNotes)notes.readOnly=true;
         append=operation==='continue';use.hidden=use.disabled=true;
         for(const b of options.children)b.disabled=true;
         preview.hidden=false;preview.textContent='';note.textContent=tr('Подготовка ответа…');
         try{
           const response=await fetch('/api/v1/writing/compose',{method:'POST',signal:controller.signal,cache:'no-store',headers:{'Content-Type':'application/json'},body:JSON.stringify({operation,text:draft,private:thread&&!notesOnly})});
           if(!response.ok)throw Error();
           const reader=response.body.pipeThrough(new TextDecoderStream()).getReader();
           let pending='',done=false;
           while(!done){
             const packet=await reader.read();if(packet.done)throw Error();
             pending+=packet.value;
             const parts=pending.split('\n');pending=parts.pop();
             for(const line of parts){
               const data=JSON.parse(line);
               if(data.done===false||controller.signal.aborted)throw Error();
               if(data.delta){preview.append(document.createTextNode(data.delta));note.textContent=''}
               if(data.done===true)done=true
             }
           }
           if(!preview.textContent.trim())throw Error();
           use.hidden=use.disabled=false
         }catch{preview.hidden=true;note.textContent=tr('Не удалось получить предложение. Ваш текст сохранён.')}
         finally{notes.readOnly=false;for(const b of options.children)b.disabled=false}
       }))
     }
     notes.oninput=()=>{use.hidden=preview.hidden=true;use.disabled=true};
     if(!useNotes)options.firstChild.focus()
   }
 }
 let dismissed='';
 editor.on('update',()=>{
   if(!editor.isFocused||panel.open||editor.isActive('codeBlock')||editor.isActive('code'))return;
   const {$from,empty,from}=editor.state.selection;
   const match=empty&&$from.parent.textBetween(0,$from.parentOffset,' ',' ').match(/(?:^|\s)(\/mod|#([\p{L}\d_-]{2,40}))$/iu);
   if(!match){dismissed='';return}
   if(dismissed===match[1])return;
   dismissed=match[1];
   const doc=editor.state.doc;
   queueMicrotask(()=>{if(!editor.isDestroyed&&editor.state.doc===doc&&editor.isFocused)show('module','Вставить модуль',{from:from-match[1].length,q:match[2]||''})})
 });
 for(const [kind,label,path] of tools){
   if(kind==='templates'&&!(forum||review&&field.name==='reply'||thread&&form.querySelector('[data-seller-toolbar]')&&!form.querySelector('[data-quick-templates]')))continue;
   if(kind==='ai'&&(notesOnly&&(form.hasAttribute('data-seller-assist')||!form.querySelector('[data-seller-toolbar]'))||review&&field.name!=='reply'))continue;
   const open=()=>show(kind,label);
   const b=button('',tr(label),open);b.dataset.tool=kind;b.append(icon(path),node('span','',tr(label)));b.setAttribute('aria-haspopup','dialog');actions.append(b);
   menuItems.push([tr(label),tr(label),open])
 }
}

import {Node as TiptapNode} from '@tiptap/core';
const cards=window.miroCards;
const refUrl=a=>cards.home+'/module-ref/'+a.id+'#'+a.format;
function content(r,format){
 return format==='link'?{type:'text',text:r.title,marks:[{type:'link',attrs:{href:cards.path(r)}}]}:{type:'moduleRef',attrs:{id:r.id,format}}
}
export const moduleRef=TiptapNode.create({
 name:'moduleRef',inline:true,group:'inline',atom:true,selectable:true,priority:1010,
 addAttributes:()=>({id:{default:null},format:{default:'card'}}),
 parseHTML:()=>[{tag:'a[href*="/module-ref/"]',priority:1000,getAttrs:a=>cards?.marker(a.href)||false}],
 renderHTML:({node})=>['a',{href:refUrl(node.attrs)},'▣'],
 renderMarkdown:n=>'[▣]('+refUrl(n.attrs)+')',
 markdownTokenizer:{name:'moduleRef',level:'inline',start:s=>s.indexOf('[▣]('),tokenize(s){
   const match=s.match(/^\[▣\]\((https?:\/\/[^\s)]+)\)/);
   const attrs=match&&cards?.marker(match[1]);
   if(attrs)return {type:'moduleRef',raw:match[0],attrs}
 }},
 parseMarkdown:(token,helpers)=>helpers.createNode('moduleRef',token.attrs),
 addNodeView(){return ({node,editor,getPos})=>{
   const dom=cards.el('span','mc-edit mc-'+node.attrs.format,'▣ '+tr('Модуль'));
   dom.contentEditable='false';
   cards.load(node.attrs.id,r=>{
     if(!dom.isConnected)return;
     const controls=cards.el('span','mc-controls');
     for(const [format,label] of [['card','Вставить карточкой'],['chip','Вставить в строку'],['link','Оставить ссылкой']]){
       if(format===node.attrs.format)continue;
       const b=cards.el('button','',tr(label));b.type='button';
       b.onclick=()=>{
         const from=getPos();
         if(from!=null)editor.chain().focus().insertContentAt({from,to:from+1},content(r,format)).run()
       };
       controls.append(b)
     }
     dom.replaceChildren(cards.display(r,node.attrs.format,true),controls)
   });
   return {dom,stopEvent:e=>!!e.target.closest('button'),ignoreMutation:()=>true}
 }}
});
export function magicPaste(editor,href){
 const slug=cards?.slug(href);
 if(!slug||editor.isActive('codeBlock')||editor.isActive('code'))return false;
 const from=editor.state.selection.from;
 const text={type:'text',text:href,marks:[{type:'link',attrs:{href}}]};
 if(!editor.chain().insertContent([text,{type:'text',text:' '}]).unsetLink().run())return false;
 const to=from+href.length;
 cards.fetchRows({slug}).then(([r])=>{
   if(!r||editor.isDestroyed||r.slug!==slug)return;
   const doc=editor.state.doc;
   if(doc.content.size>=to&&doc.textBetween(from,to)===href&&doc.nodeAt(from)?.marks.some(m=>m.attrs.href===href))
     editor.commands.insertContentAt({from,to},content(r,'card'),{updateSelection:false})
 }).catch(()=>{});
 return true
}
