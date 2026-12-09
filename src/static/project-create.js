'use strict';
function atomicProjectFolder(value){
 if(typeof value!=='string')throw new Error('Введите название новой папки');
 const name=value.trim();
 if(!name||name.length>100||name!==value||name==='.'||name==='..'||name.toLowerCase()==='.atomic-trash'||/[\\/:,<>"|?*\x00-\x1f]/.test(name)||/[. ]$/.test(name))throw new Error('Укажите одно имя новой папки внутри '+workspaceDisplayRoot()+', без пути и специальных символов');
 if(/^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$)/i.test(name))throw new Error('Это имя папки зарезервировано Windows');
 return name;
}
function atomicDefaultFolder(name){return String(name||'').normalize('NFKC').trim().replace(/\s+/gu,'-').replace(/[^\p{L}\p{N}_-]/gu,'').slice(0,100);}
async function atomicCreateProject(name,folder){
 if(busy)throw new Error('Дождитесь завершения работы агента');
 if(typeof name!=='string'||!name.trim()||name.trim().length>80)throw new Error('Введите имя проекта длиной до 80 символов');
 if(chats.length>=100)throw new Error('Достигнут лимит диалогов. Удалите ненужный диалог перед созданием проекта');
 folder=atomicProjectFolder(folder);
 const listing=await workspace('tool',{action:'list',path:'.'});
 if((listing.entries||[]).some(e=>String(e.name).toLocaleLowerCase()===folder.toLocaleLowerCase()))throw new Error('Такая папка уже существует. Выберите другое имя; существующие проекты не перезаписываются');
 const result=await workspace('tool',{action:'mkdir',path:folder});
 if(result.action!=='mkdir'||result.path!==folder||typeof result.pending!=='string')throw new Error('Сервер не подтвердил создание выбранной папки');
 const applied=await workspace('apply',{ticket:result.pending});
 if(!applied.applied)throw new Error('Не удалось создать папку проекта');
 fresh();const c=current();c.project=folder;c.projectName=name.trim();c.title=name.trim();
 if(typeof runProjectSnapshot!=='undefined')runProjectSnapshot=folder;
 save();render();await refreshProjects();return c;
}
(()=>{
 const dialog=document.createElement('dialog');dialog.id='create-project';
 const heading=document.createElement('h2');heading.textContent='Новый проект';
 const description=document.createElement('p');description.textContent='Создаётся отдельная новая папка внутри '+workspaceDisplayRoot()+' и новый диалог. Существующие папки не изменяются.';
 const form=document.createElement('form');
 const name=document.createElement('input');name.id='project-display-name';name.type='text';name.maxLength=80;name.required=true;name.autocomplete='off';name.placeholder='Например, Мой сайт';
 const nameLabel=document.createElement('label');nameLabel.append(document.createTextNode('Имя проекта '),name);
 const folder=document.createElement('input');folder.id='project-folder-name';folder.type='text';folder.maxLength=100;folder.required=true;folder.autocomplete='off';folder.placeholder='my-site';
 const folderLabel=document.createElement('label');folderLabel.append(document.createTextNode('Новая папка '),folder);
 const path=document.createElement('code');path.id='new-project-path';path.textContent=workspaceDisplayRoot()+'/';
 const status=document.createElement('p');status.setAttribute('role','status');
 const actions=document.createElement('div');actions.className='session-actions';
 const create=document.createElement('button');create.type='submit';create.textContent='Создать проект';
 const close=document.createElement('button');close.type='button';close.textContent='Отмена';close.onclick=()=>dialog.close();actions.append(create,close);
 let folderEdited=false,submitting=false;
 function updatePath(){path.textContent=workspaceDisplayRoot()+'/'+folder.value;}
 name.oninput=()=>{if(!folderEdited)folder.value=atomicDefaultFolder(name.value);updatePath();};
 folder.oninput=()=>{folderEdited=true;updatePath();};
 form.onsubmit=async event=>{event.preventDefault();if(submitting)return;submitting=true;create.disabled=true;close.disabled=true;name.disabled=true;folder.disabled=true;status.textContent='Создаю новую папку проекта...';try{await atomicCreateProject(name.value,folder.value);dialog.close();$('input').focus();$('notice').textContent='Проект создан. Рабочая папка показана слева.';}catch(e){status.textContent=e.message;}finally{submitting=false;create.disabled=false;close.disabled=false;name.disabled=false;folder.disabled=false;}};
 dialog.addEventListener('cancel',e=>{if(submitting)e.preventDefault();});
 form.append(nameLabel,folderLabel,path,status,actions);dialog.append(heading,description,form);document.body.append(dialog);
 const open=document.createElement('button');open.id='new-project';open.type='button';open.textContent='+ Новый проект';open.className='project-row';
 open.onclick=async()=>{await RuntimeConfig.ready;description.textContent='Создаётся отдельная новая папка внутри '+workspaceDisplayRoot()+' и новый диалог. Существующие папки не изменяются.';if(busy){$('notice').textContent='Дождитесь завершения работы агента';return;}folderEdited=false;name.value='';folder.value='';status.textContent='';updatePath();dialog.showModal();name.focus();};
 document.querySelector('.project-section').insertBefore(open,$('projects'));
})();
