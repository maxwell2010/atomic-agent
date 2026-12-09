const fs=require('node:fs'),vm=require('node:vm'),assert=require('node:assert/strict');
const source=fs.readFileSync('src/static/agent.js','utf8');const fn=source.slice(source.indexOf('function selectAtomicProject('),source.indexOf('async function refreshProjects('));
const state={busy:false,chats:[{id:'one',project:'first',title:'Keep this',messages:[{role:'user',content:'original'}]},{id:'two',project:'second',messages:[]}],active:'one',pathInput:{value:'.'},crypto:{randomUUID:()=> 'created'},save(){},render(){},refreshProjects(){},notice:{textContent:''}};
state.current=()=>state.chats.find(c=>c.id===state.active);state.$=()=>state.notice;vm.createContext(state);vm.runInContext(fn,state);
state.selectAtomicProject('second');assert.equal(state.active,'two');assert.equal(state.chats[0].project,'first');assert.equal(state.chats[0].messages[0].content,'original');assert.equal(state.pathInput.value,'second');
state.selectAtomicProject('third');assert.equal(state.current().project,'third');assert.equal(state.chats.length,3);state.selectAtomicProject('third');assert.equal(state.chats.length,3);
state.chats=Array.from({length:100},(_,i)=>({id:String(i),project:'existing'}));state.active='0';state.selectAtomicProject('extra');assert.equal(state.chats.length,100);assert.equal(state.active,'0');assert.ok(state.notice.textContent.includes('100'));
state.busy=true;state.selectAtomicProject('another');assert.equal(state.active,'0');console.log('Project navigation: existing chat, new project, no reassignment, limit and busy checks passed');
