'use strict';
window.RuntimeConfig = (() => {
  let value = null;
  const ready = fetch('/client-config', {cache:'no-store', signal:AbortSignal.timeout(6000)})
    .then(async response => {
      if (!response.ok) throw new Error('Настройки приложения недоступны');
      const config = await response.json();
      if (typeof config.modelId !== 'string' || typeof config.modelLabel !== 'string' || typeof config.workspaceRoot !== 'string' || !['docker','disabled'].includes(config.executionBackend) || !Number.isInteger(config.contextLimit) || !Number.isInteger(config.outputLimit) || config.outputLimit<1 || config.outputLimit>config.contextLimit) throw new Error('Некорректные настройки приложения');
      value = Object.freeze({...config, capabilities:Object.freeze({...config.capabilities})});
      document.querySelectorAll('.workspace-root').forEach(node => {node.textContent=value.workspaceRoot;});
      const label=document.getElementById('model-label');if(label) label.textContent=value.modelLabel;
      document.querySelectorAll('.message.assistant>.role').forEach(node=>{node.textContent=value.modelLabel;});
      const limits=document.getElementById('runtime-limits');if(limits)limits.textContent='Общий контекст: '+value.contextLimit+' токенов. Максимум ответа: '+value.outputLimit+'. При заполнении начните новый чат. История сохраняется только в браузере; не вводите секреты.';
      const tokens=document.getElementById('tokens');if(tokens){for(const option of [...tokens.options])if(Number(option.value)>value.outputLimit)option.remove();if(!tokens.options.length){const option=document.createElement('option');option.value=String(value.outputLimit);option.textContent=String(value.outputLimit);tokens.append(option);}}
      return value;
    });
  ready.catch(() => {});
  return {get ready(){return ready.then(()=>value);}, get value(){return value;}, selectModel(id,label){
    if(typeof id!=='string'||!/^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$/.test(id))throw new Error('Некорректный идентификатор модели');
    if(!value)throw new Error('Настройки ещё загружаются');
    value=Object.freeze({...value,modelId:id,modelLabel:typeof label==='string'?label:id});
    const header=document.getElementById('model-label');if(header)header.textContent=value.modelLabel;
    return value;
  }};
})();

window.workspaceDisplayRoot = () => RuntimeConfig.value?.workspaceRoot || 'Рабочая папка';

window.runtimeOutputTokens = (requested, config=RuntimeConfig.value) => {const limit=config?.outputLimit||4096;const n=Number(requested);return Math.max(1,Math.min(limit,Number.isFinite(n)?Math.floor(n):512));};
