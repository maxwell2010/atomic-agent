'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const fixture={modelId:'fixture',modelLabel:'Fixture',workspaceRoot:'/workspace',executionBackend:'disabled',capabilities:{execution:false,browser:false},contextLimit:512,outputLimit:64};
const context={document:{querySelectorAll:()=>[],getElementById:()=>null},fetch:async()=>({ok:true,json:async()=>fixture}),AbortSignal:{timeout:()=>undefined}};
context.window=context;vm.createContext(context);
vm.runInContext(fs.readFileSync(path.join(__dirname,'../static/runtime-config.js'),'utf8'),context);
context.RuntimeConfig.ready.then(()=>{
    assert.equal(context.runtimeOutputTokens(1024),64);
    assert.equal(context.runtimeOutputTokens(512),64);
    assert.equal(context.runtimeOutputTokens(-1),1);
    assert.equal(context.runtimeOutputTokens(12.9),12);
    assert.equal(context.runtimeOutputTokens(NaN),64);
    assert.equal(context.runtimeOutputTokens(16),16);
    console.log('Runtime output limits: 6 assertions passed');
}).catch(error=>{console.error(error);process.exitCode=1;});
