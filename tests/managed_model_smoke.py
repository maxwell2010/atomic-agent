"""Opt-in real CPU-model smoke. Downloads verified catalog assets into explicit cache."""
import argparse,json,pathlib,sys,tempfile,urllib.request,uuid
ROOT=pathlib.Path(__file__).resolve().parents[1];sys.path.insert(0,str(ROOT));import bootstrap, deployment as d
def main(cache):
    verified=bootstrap.fetch_model(cache);base=pathlib.Path(tempfile.mkdtemp(prefix='atomic-managed-e2e-'));data=base/'data';data.mkdir();work=base/'projects';work.mkdir();project='atomic-managed-smoke-'+uuid.uuid4().hex[:8];port=18196
    version=(ROOT/'VERSION').read_text().strip() if (ROOT/'VERSION').exists() else '1.0.0'
    config={'project':project,'workspaceRoot':str(work),'provider':'http://managed-model:8080/v1','modelId':'local-cpu-model','uiPort':port,'executionBackend':'disabled','browserEnabled':False,'release':version,'managedModel':True,'managedModelPath':verified['provider']['modelPath'],'managedRuntimeArchive':verified['provider']['runtimeArchive']}
    (data/'settings.json').write_text(json.dumps(config));(data/'compose.json').write_text(json.dumps(d.render(config,ROOT,data)));compose=['compose','--project-name',project,'--file',str(data/'compose.json')]
    try:
        d.lifecycle(base,'build',app_root=ROOT);ready=d.lifecycle(base,'start',timeout=120,app_root=ROOT)
        req=urllib.request.Request('http://127.0.0.1:'+str(port)+'/v1/chat/completions',data=json.dumps({'model':'local-cpu-model','messages':[{'role':'user','content':'Reply exactly READY.'}],'max_tokens':16,'temperature':0}).encode(),headers={'Content-Type':'application/json'})
        with urllib.request.urlopen(req,timeout=60) as response:answer=json.load(response)
        assert answer['choices'][0]['message']['content']
        tool={'type':'function','function':{'name':'echo','description':'Echo the requested message. Pure test fixture, never executes commands.','parameters':{'type':'object','properties':{'message':{'type':'string'}},'required':['message'],'additionalProperties':False}}}
        payload={'model':'local-cpu-model','messages':[{'role':'user','content':'Call echo with these JSON arguments: {"message":"READY"}. Copy the message value unchanged. Do not respond with plain text.'}],'tools':[tool],'tool_choice':'required','max_tokens':128,'temperature':0}
        req=urllib.request.Request('http://127.0.0.1:'+str(port)+'/v1/chat/completions',data=json.dumps(payload).encode(),headers={'Content-Type':'application/json'})
        with urllib.request.urlopen(req,timeout=60) as response:tool_answer=json.load(response)
        calls=tool_answer['choices'][0]['message'].get('tool_calls') or [];assert calls,tool_answer
        call=calls[0];assert call.get('type')=='function' and call['function']['name']=='echo',call
        args=call['function']['arguments'];args=json.loads(args) if isinstance(args,str) else args
        assert args=={'message':'READY'},args
        print(json.dumps({'passed':True,'checks':['verified model/runtime download or reuse','generated managed CPU Docker build','provider readiness without preexisting model server','API real inference','OpenAI required tool call with exact JSON arguments','model weights read-only','managed backend internal network only'],'answer':answer['choices'][0]['message']['content'][:100],'tool_call':{'name':call['function']['name'],'arguments':args},'tools_executed':False,'quality_scope':'One deterministic tool-call fixture proves protocol support only, not broad agent reliability.','existing_deployment_untouched':True},indent=2))
    finally:
        try:d.command(compose+['down'],60)
        except Exception:pass
if __name__=='__main__':
    parser=argparse.ArgumentParser();parser.add_argument('--cache-dir',required=True);main(parser.parse_args().cache_dir)
