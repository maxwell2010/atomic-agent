'use strict';
const atomicModelSelect=document.createElement('select');atomicModelSelect.id='active-model';atomicModelSelect.setAttribute('aria-label','Модель');atomicModelSelect.title='Модель текущего провайдера. Провайдер меняется через настройки запуска приложения.';atomicModelSelect.disabled=true;
const atomicModelWrapper=document.createElement('label');atomicModelWrapper.className='model-picker';atomicModelWrapper.append(atomicModelSelect);
const atomicModelStatus=document.createElement('span');atomicModelStatus.id='model-picker-status';atomicModelStatus.setAttribute('role','status');atomicModelStatus.hidden=true;atomicModelWrapper.append(atomicModelStatus);
(document.getElementById('model-picker-slot')||document.querySelector('main header')).append(atomicModelWrapper);
let atomicListedModels=[],atomicDefaultModel=null;
window.modelHealthPath=()=>'/health'+(RuntimeConfig.value?.modelId?'?model='+encodeURIComponent(RuntimeConfig.value.modelId):'');
function atomicChooseModel(id,persist=true){
 const model=atomicListedModels.find(m=>m.id===id);if(!model)throw new Error('Модель отсутствует у настроенного провайдера');
 const label=id===atomicDefaultModel.modelId?atomicDefaultModel.modelLabel:id;
 RuntimeConfig.selectModel(id,label);atomicModelSelect.value=id;
 if(persist){prefs.modelId=id;save();}
 const loading=model.status?.value==='loading';atomicModelStatus.hidden=!loading;atomicModelStatus.textContent=loading?'Загружается':'';
 if(typeof check==='function')check();
}
async function atomicRefreshModels(){
 try{
  const config=await RuntimeConfig.ready;if(!atomicDefaultModel)atomicDefaultModel={modelId:config.modelId,modelLabel:config.modelLabel};
  const response=await fetch('/v1/models',{cache:'no-store',signal:AbortSignal.timeout(10000)});if(!response.ok)throw new Error('Список моделей временно недоступен');const data=await response.json();
  atomicListedModels=(Array.isArray(data.data)?data.data:[]).filter(m=>m&&typeof m.id==='string'&&/^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$/.test(m.id)).slice(0,1000);
  atomicModelSelect.replaceChildren();for(const m of atomicListedModels){const option=document.createElement('option');option.value=m.id;const state=m.status?.value;option.textContent=m.id+(state==='loading'?' · загружается':state==='unloaded'||state==='not-loaded'?' · не загружена':'');atomicModelSelect.append(option);}
  const id=[RuntimeConfig.value.modelId,prefs.modelId,atomicDefaultModel.modelId].find(id=>atomicListedModels.some(m=>m.id===id))||atomicListedModels[0]?.id;
  // Saved preference wins on the first successful list, current selection thereafter.
  const selected=atomicModelSelect.dataset.initialized?id:atomicListedModels.some(m=>m.id===prefs.modelId)?prefs.modelId:id;
  if(selected){atomicChooseModel(selected,false);atomicModelSelect.dataset.initialized='true';}
  atomicModelSelect.disabled=!!busy||!selected;
  if(!selected){atomicModelStatus.hidden=false;atomicModelStatus.textContent='Нет доступной модели';}
 }catch(e){atomicModelSelect.disabled=true;atomicModelStatus.hidden=false;atomicModelStatus.textContent=e.message;}
}
atomicModelSelect.onchange=()=>{if(busy){atomicModelSelect.value=RuntimeConfig.value.modelId;return;}try{atomicChooseModel(atomicModelSelect.value);}catch(e){atomicModelStatus.hidden=false;atomicModelStatus.textContent=e.message;}};
const atomicModelBusyBase=setBusy;setBusy=function(value){atomicModelBusyBase(value);atomicModelSelect.disabled=value||!atomicListedModels.length;};
atomicRefreshModels();setInterval(()=>{if(!busy)atomicRefreshModels();},30000);
