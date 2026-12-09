'use strict';
(()=>{
 const tools=document.createElement('dialog');tools.id='tools-panel';
 const title=document.createElement('h2');title.textContent='Инструменты проекта';tools.append(title);
 const intro=document.createElement('p');intro.textContent='Файлы, запуск кода и отдельный браузер для работы над задачей.';tools.append(intro);
 for(const node of [...document.querySelectorAll('.workspace-controls,.session-sidebar-controls,.execution-controls')]){
  if(node.closest('#options'))continue;tools.append(node);
 }
 const close=document.createElement('button');close.type='button';close.className='close-tools';close.textContent='Закрыть';close.onclick=()=>tools.close();tools.append(close);document.body.append(tools);
 // Close the tools drawer before its existing button opens another dialog.
 tools.addEventListener('click',e=>{if(e.target.closest('button')&&!e.target.closest('.close-tools'))tools.close();},true);
 function showTools(){if(!tools.open)tools.showModal();}
 document.querySelectorAll('[data-open-tools]').forEach(b=>b.onclick=showTools);
 document.querySelectorAll('[data-open-settings]').forEach(b=>b.onclick=()=>$('settings').click());
 document.querySelectorAll('[data-open-projects]').forEach(b=>b.onclick=()=>{document.body.classList.add('sidebar-open');$('projects').scrollIntoView({block:'nearest'});});
 document.querySelectorAll('[data-open-chat]').forEach(b=>b.onclick=()=>{$('input').focus();});
 $('header-files').onclick=()=>$('files').click();
 const settings=$('settings');document.querySelector('.sidebar-footer-actions').prepend(settings);
 $('composer-mode').onclick=()=>{$('open-agent-preferences').click();};
 const theme=$('theme');let chosen='dark';try{chosen=localStorage.getItem('atomic-ui-theme')||'dark';}catch{}
 function setTheme(value){document.body.dataset.theme=value;theme.textContent=value==='dark'?'Светлая тема':'Тёмная тема';}
 setTheme(chosen);theme.onclick=()=>{const v=document.body.dataset.theme==='dark'?'light':'dark';setTheme(v);try{localStorage.setItem('atomic-ui-theme',v);}catch{}};
 function filter(){const term=$('chat-search').value.toLocaleLowerCase().trim();for(const row of $('history').children)row.hidden=!!term&&!row.textContent.toLocaleLowerCase().includes(term);for(const row of $('projects').children)row.hidden=!!term&&!row.textContent.toLocaleLowerCase().includes(term);}
 $('chat-search').addEventListener('input',filter);
 function selectChat(id){if(busy)return;active=id;save();render();document.body.classList.remove('sidebar-open');$('menu').setAttribute('aria-expanded','false');}
 function decorate(){
  $('chat-title').textContent=current()?.title||'Новый чат';
  $('header-files').textContent=current()?.project||'Папка проекта';
  $('composer-mode').textContent={'auto':'Авто · файлы и тесты','manual':'С подтверждением','read-only':'Только чтение'}[getAgentMode()]||'Режим работы';
  for(const row of $('projects').querySelectorAll('.managed-project-row')){
   const projectButton=row.querySelector('button');const name=projectButton?.textContent;if(!name)continue;
   projectButton.onclick=()=>selectAtomicProject(name);
   row.querySelector('.project-chats')?.remove();const list=document.createElement('div');list.className='project-chats';
   for(const c of chats.filter(c=>c.project===name)){const b=document.createElement('button');b.type='button';b.textContent=c.title;b.title=c.title;b.className=c.id===active?'active':'';b.disabled=busy;b.onclick=()=>selectChat(c.id);list.append(b);}
   if(list.children.length)row.append(list);
  }filter();
 }
 const previousRender=render;render=function(){previousRender();decorate();};
 const previousRefresh=refreshProjects;refreshProjects=async function(){await previousRefresh();decorate();};
 const previousMode=atomicApplyMode;atomicApplyMode=function(){previousMode();decorate();};
 const previousBusy=setBusy;setBusy=function(value){previousBusy(value);decorate();};
 document.addEventListener('keydown',e=>{if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){e.preventDefault();document.body.classList.add('sidebar-open');$('chat-search').focus();}if(e.key==='Escape')document.body.classList.remove('sidebar-open');});
 const draftKey='candy-message-draft';try{if(!$('input').value)$('input').value=sessionStorage.getItem(draftKey)||'';}catch{}
 $('input').addEventListener('input',()=>{try{sessionStorage.setItem(draftKey,$('input').value);}catch{}});
 const uiVersion=document.querySelector('meta[name="application-version"]')?.content;
 const versionLabel=document.createElement('span');versionLabel.className='app-version';versionLabel.textContent=uiVersion?'v'+uiVersion:'';document.querySelector('aside footer').append(versionLabel);
 const reloadButton=document.createElement('button');reloadButton.type='button';reloadButton.className='update-interface';reloadButton.textContent='Обновить интерфейс';reloadButton.hidden=true;reloadButton.onclick=()=>{if(busy)return;try{sessionStorage.setItem(draftKey,$('input').value);}catch{}location.reload();};document.querySelector('main header').append(reloadButton);
 setInterval(async()=>{try{const r=await fetch('/index.html',{cache:'no-store',signal:AbortSignal.timeout(6000)});if(!r.ok)return;const next=(await r.text()).match(/name="application-version" content="([^"]+)"/);if(!next||!uiVersion||next[1]===uiVersion)return;reloadButton.hidden=false;if(!busy&&!$('input').value&&!document.querySelector('dialog[open]'))location.reload();}catch{}},30000);
 RuntimeConfig.ready.then(()=>{decorate();refreshProjects();}).catch(()=>{});decorate();
})();
