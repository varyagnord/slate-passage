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
export function composeTools({editor,field,wrap,foot,signal,node,button,insert,menuItems,hide}){
 const form=field.form, thread=form.hasAttribute('data-thread-compose'), forum=field.hasAttribute('data-forum-textarea');
 const review=form.action.includes('/reviews'), product=['product-html','doc-html'].includes(field.id);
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
 const close=button('×',tr('Закрыть'),()=>panel.close());head.append(title,close);panel.append(head,body);wrap.append(panel);
 let job;
 const stop=()=>job?.abort();
 signal.addEventListener('abort',()=>{stop();panel.remove()},{once:true});
 panel.addEventListener('close',()=>{stop();body.replaceChildren();if(!signal.aborted)editor.commands.focus()});
 panel.addEventListener('click',e=>{if(e.target===panel)panel.close()});
 const action=(key,fn)=>button(tr(key),tr(key),fn);
 function show(kind,label){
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
     const input=node('input'), list=node('div','mw-options');
     input.type='search';input.maxLength=80;input.placeholder=tr('Введите название модуля');input.setAttribute('aria-label',input.placeholder);
     body.append(input,note,list);input.focus();
     let timer,query;
     controller.signal.addEventListener('abort',()=>{clearTimeout(timer);query?.abort()});
     input.oninput=()=>{
       clearTimeout(timer);query?.abort();list.replaceChildren();note.textContent='';
       const q=input.value.trim();if(q.length<2)return;
       note.textContent=tr('Поиск…');
       timer=setTimeout(async()=>{
         const request=query=new AbortController();
         try{
           const res=await fetch('/api/v1/catalog/suggestions?'+new URLSearchParams({q}),{signal:request.signal,credentials:'omit',headers:{'Accept-Language':lang}});
           if(!res.ok)throw Error();
           const rows=await res.json();if(request.signal.aborted)return;
           for(const r of rows){
             if(!/^[a-z0-9_-]+$/i.test(r.slug)||!r.title)continue;
             const path=(lang==='ru'?'':'/'+lang)+'/module/'+r.slug;
             const href=new URL(path,location.origin).href;
             const prefix=from>1&&/\S$/.test(initial.textBetween(from-1,from,' '))?[{type:'text',text:' '}]:[];
             const choice=button(r.title,tr('Вставить ссылку на модуль')+' · '+r.title,()=>apply(()=>
               editor.chain().insertContentAt({from,to},[...prefix,{type:'text',text:r.title,marks:[{type:'link',attrs:{href}}]},{type:'text',text:' '}]).unsetLink().run()));
             choice.append(node('small','',path));list.append(choice)
           }
           note.textContent=list.childElementCount?'':tr('Ничего не найдено')
         }catch{if(!request.signal.aborted)note.textContent=tr('Не удалось загрузить результаты')}
       },220)
     };
     input.onkeydown=e=>{
       if(e.key==='ArrowDown'||e.key==='Enter'&&!e.isComposing){e.preventDefault();list.firstChild?.focus()}
     };
     list.onkeydown=e=>{
       if(e.key==='ArrowDown'||e.key==='ArrowUp'){
         e.preventDefault();(e.key==='ArrowDown'?e.target.nextSibling:e.target.previousSibling||input)?.focus()
       }
     };
   }else if(kind==='templates'){
     const list=node('div','mw-options');
     for(const [name,text] of [['Уточнить версию','Пришлите, пожалуйста, версии OpenCart и PHP, а также версию модуля.'],['Запросить детали','Подскажите, после какого действия возникла ошибка? Если приложите скриншот, скройте пароли и личные данные.'],['Проверить исправление','Проверьте, пожалуйста, работу модуля после обновления и сообщите, всё ли работает как ожидалось.']]){
       const choice=action(name,()=>apply(()=>insert(tr(text))));choice.append(node('small','',tr(text)));list.append(choice)
     }
     body.append(note,list);list.firstChild.focus()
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
 for(const [kind,label,path] of tools){
   if(kind==='templates'&&!(forum||review&&field.name==='reply'||thread&&form.querySelector('[data-seller-toolbar]')&&!form.querySelector('[data-quick-templates]')))continue;
   if(kind==='ai'&&(notesOnly&&!form.querySelector('[data-seller-toolbar]')||review&&field.name!=='reply'))continue;
   const open=()=>show(kind,label);
   const b=button('',tr(label),open);b.dataset.tool=kind;b.append(icon(path),node('span','',tr(label)));b.setAttribute('aria-haspopup','dialog');actions.append(b);
   menuItems.push([tr(label),tr(label),open])
 }
}
