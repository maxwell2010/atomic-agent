'use strict';
window.RuntimeConfig = (() => {
  let value = null;
  const ready = fetch('/client-config', {cache:'no-store', signal:AbortSignal.timeout(6000)})
    .then(async response => {
      if (!response.ok) throw new Error('РќР°СЃС‚СЂРѕР№РєРё РїСЂРёР»РѕР¶РµРЅРёСЏ РЅРµРґРѕСЃС‚СѓРїРЅС‹');
      const config = await response.json();
      if (typeof config.modelId !== 'string' || typeof config.modelLabel !== 'string' || typeof config.workspaceRoot !== 'string' || !['docker','disabled'].includes(config.executionBackend)) throw new Error('РќРµРєРѕСЂСЂРµРєС‚РЅС‹Рµ РЅР°СЃС‚СЂРѕР№РєРё РїСЂРёР»РѕР¶РµРЅРёСЏ');
      value = Object.freeze({...config, capabilities:Object.freeze({...config.capabilities})});
      document.querySelectorAll('.workspace-root').forEach(node => {node.textContent=value.workspaceRoot;});
      const label=document.getElementById('model-label');if(label) label.textContent=value.modelLabel;
      document.querySelectorAll('.message.assistant>.role').forEach(node=>{node.textContent=value.modelLabel;});
      return value;
    });
  ready.catch(() => {});
  return {ready, get value(){return value;}};
})();

window.workspaceDisplayRoot = () => RuntimeConfig.value?.workspaceRoot || 'Р Р°Р±РѕС‡Р°СЏ РїР°РїРєР°';
