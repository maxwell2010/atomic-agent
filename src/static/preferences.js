'use strict';
const atomicPreferenceKey='atomic-agent-preferences-v1';
const atomicModes=['auto','manual','read-only'];
function atomicCleanPreferences(value){
 const source=value&&typeof value==='object'&&!Array.isArray(value)?value:{};
 const clean={version:1,mode:atomicModes.includes(source.mode)?source.mode:'auto',rules:typeof source.rules==='string'?source.rules.slice(0,6000):'',profiles:[]};
 for(const p of Array.isArray(source.profiles)?source.profiles.slice(0,20):[]){
  if(!p||typeof p!=='object'||Array.isArray(p)||typeof p.name!=='string'||!p.name.trim()||typeof p.rules!=='string'||!atomicModes.includes(p.baseMode))continue;
  clean.profiles.push({id:typeof p.id==='string'&&/^[a-zA-Z0-9-]{1,80}$/.test(p.id)?p.id:crypto.randomUUID(),name:p.name.trim().slice(0,80),rules:p.rules.slice(0,6000),baseMode:p.baseMode});
 }return clean;
}
let atomicPreferences;
try{atomicPreferences=atomicCleanPreferences(JSON.parse(localStorage.getItem(atomicPreferenceKey)));}catch{atomicPreferences=atomicCleanPreferences(null);}
function getAgentMode(){return atomicPreferences.mode;}
function agentSavedRules(){return atomicPreferences.rules;}
function assertModeAction(toolName,args){
 if(getAgentMode()!=='read-only')return;
 if(toolName==='filesystem'&&!['list','read'].includes(args?.action))throw new Error('В режиме «Только чтение» изменения файлов отключены.');
 if(toolName==='run_project')throw new Error('В режиме «Только чтение» запуск кода отключён.');
 if((toolName==='browser_site'||toolName==='browser')&&!['snapshot','console','html','network','performance'].includes(args?.action))throw new Error('В режиме «Только чтение» действия на сайте отключены.');
}
function atomicPersistPreferences(){localStorage.setItem(atomicPreferenceKey,JSON.stringify(atomicPreferences));}
function atomicApplyMode(){
 if(typeof easyAutomation!=='undefined')easyAutomation=getAgentMode()==='auto';
 try{localStorage.setItem('atomic-easy-automation',String(getAgentMode()==='auto'));}catch{}
 if(typeof easySyncControls==='function')easySyncControls();const executionPanel=document.querySelector('.execution-controls');if(executionPanel)executionPanel.hidden=getAgentMode()!=='manual'||RuntimeConfig.value?.capabilities.execution!==true;
 if(getAgentMode()==='read-only')for(const id of ['run-mode','auto-fix'])if($(id))$(id).checked=false;
 if($('preferences-mode-label'))$('preferences-mode-label').textContent={'auto':'Авто','manual':'С подтверждением','read-only':'Только чтение'}[getAgentMode()];
}
const preferenceDialog=document.createElement('dialog');preferenceDialog.id='agent-preferences';
const preferenceHeading=document.createElement('h2');preferenceHeading.textContent='Правила и режимы';
const preferenceNote=document.createElement('p');preferenceNote.textContent='Правила сохраняются в этом браузере и добавляются к новым запросам агента. Они задают стиль и порядок работы, но не расширяют доступ к папкам, сети или сайтам.';
const preferenceModes=document.createElement('select');preferenceModes.setAttribute('aria-label','Режим работы');
for(const [value,name]of [['auto','Авто - файлы и тесты'],['manual','С подтверждением изменений'],['read-only','Только чтение']]){const option=document.createElement('option');option.value=value;option.textContent=name;preferenceModes.append(option);}
const modeLabel=document.createElement('label');modeLabel.append(document.createTextNode('Режим '),preferenceModes);
const preferenceRules=document.createElement('textarea');preferenceRules.rows=10;preferenceRules.maxLength=6000;preferenceRules.placeholder='Например: отвечай по-русски, используй короткий дефис, проверяй тесты после изменения кода.';preferenceRules.setAttribute('aria-label','Сохранённые правила');
const scopeNote=document.createElement('p');scopeNote.textContent='Авто применяется к локальным файлам и тестам в Workspace. Клики и JavaScript на сайтах требуют отдельного подтверждения. «Только чтение» ограничивает инструменты агента; ручные действия в оболочке остаются под вашим управлением.';
const profileHeading=document.createElement('h3');profileHeading.textContent='Свои режимы';
const profileSelect=document.createElement('select');profileSelect.setAttribute('aria-label','Сохранённый режим');
const profileName=document.createElement('input');profileName.type='text';profileName.maxLength=80;profileName.placeholder='Название своего режима';profileName.setAttribute('aria-label','Название режима');
const preferenceStatus=document.createElement('p');preferenceStatus.setAttribute('role','status');
const preferenceActions=document.createElement('div');preferenceActions.className='session-actions';
function atomicPreferenceButton(text,fn){const b=document.createElement('button');b.type='button';b.textContent=text;b.onclick=()=>{try{fn();}catch(e){preferenceStatus.textContent=e.message;}};return b;}
function atomicRenderProfiles(){profileSelect.replaceChildren();const initial=document.createElement('option');initial.value='';initial.textContent='Выберите сохранённый режим';profileSelect.append(initial);for(const p of atomicPreferences.profiles){const option=document.createElement('option');option.value=p.id;option.textContent=p.name;profileSelect.append(option);}}
const loadProfile=atomicPreferenceButton('Загрузить режим',()=>{const p=atomicPreferences.profiles.find(p=>p.id===profileSelect.value);if(!p)throw new Error('Выберите режим');preferenceModes.value=p.baseMode;preferenceRules.value=p.rules;profileName.value=p.name;preferenceStatus.textContent='Режим загружен в редактор. Нажмите «Сохранить», чтобы применить.';});
const saveProfile=atomicPreferenceButton('Сохранить свой режим',()=>{const name=profileName.value.trim();if(!name)throw new Error('Введите название режима');const index=atomicPreferences.profiles.findIndex(p=>p.name.toLocaleLowerCase()===name.toLocaleLowerCase());if(index<0&&atomicPreferences.profiles.length>=20)throw new Error('Доступно не более 20 своих режимов. Можно обновить существующий по имени.');const p={id:index>=0?atomicPreferences.profiles[index].id:crypto.randomUUID(),name:name.slice(0,80),rules:preferenceRules.value.slice(0,6000),baseMode:atomicModes.includes(preferenceModes.value)?preferenceModes.value:'auto'};if(index>=0)atomicPreferences.profiles[index]=p;else atomicPreferences.profiles.push(p);atomicPersistPreferences();atomicRenderProfiles();profileSelect.value=p.id;preferenceStatus.textContent='Свой режим сохранён. Основные настройки применяются кнопкой «Сохранить».';});
preferenceActions.append(atomicPreferenceButton('Сохранить',()=>{atomicPreferences.mode=atomicModes.includes(preferenceModes.value)?preferenceModes.value:'auto';atomicPreferences.rules=preferenceRules.value.slice(0,6000);atomicPersistPreferences();atomicApplyMode();preferenceDialog.close();}),atomicPreferenceButton('Закрыть',()=>preferenceDialog.close()));
const profileActions=document.createElement('div');profileActions.className='session-actions';profileActions.append(loadProfile,saveProfile);
preferenceDialog.append(preferenceHeading,preferenceNote,modeLabel,preferenceRules,scopeNote,profileHeading,profileSelect,profileName,profileActions,preferenceStatus,preferenceActions);document.body.append(preferenceDialog);
const preferenceOpen=document.createElement('button');preferenceOpen.type='button';preferenceOpen.id='open-agent-preferences';preferenceOpen.textContent='Правила и режимы';
preferenceOpen.onclick=()=>{preferenceModes.value=getAgentMode();preferenceRules.value=agentSavedRules();profileName.value='';preferenceStatus.textContent='';atomicRenderProfiles();preferenceDialog.showModal();};
const modeIndicator=document.createElement('span');modeIndicator.id='preferences-mode-label';modeIndicator.className='empty-projects';
const preferenceSidebar=document.createElement('div');preferenceSidebar.className='session-sidebar-controls';preferenceSidebar.append(preferenceOpen,modeIndicator);options.querySelector('form').insertBefore(preferenceSidebar,options.querySelector('button'));
if($('easy-mode'))$('easy-mode').addEventListener('change',()=>{atomicPreferences.mode=$('easy-mode').checked?'auto':'manual';try{atomicPersistPreferences();}catch{}atomicApplyMode();});
atomicApplyMode();

RuntimeConfig.ready.then(()=>atomicApplyMode()).catch(()=>atomicApplyMode());
