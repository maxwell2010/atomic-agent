"""Opt-in actual Docker smoke; own temporary project only, no existing model/deployment."""
import json,pathlib,sys,tempfile,time,urllib.request,uuid
ROOT=pathlib.Path(__file__).resolve().parents[1];sys.path.insert(0,str(ROOT));import deployment as d
MOCK='''import http.server,json
class H(http.server.BaseHTTPRequestHandler):
 def do_GET(self):
  b=json.dumps({'status':'ok','model':'smoke-model'} if self.path=='/health' else {'data':[{'id':'smoke-model'}]}).encode();self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(b)));self.end_headers();self.wfile.write(b)
 def log_message(self,*a):pass
http.server.ThreadingHTTPServer(('0.0.0.0',8000),H).serve_forever()
'''
def main():
    base=pathlib.Path(tempfile.mkdtemp(prefix='atomic-core-smoke-'));data=base/'data';data.mkdir();work=base/'projects';work.mkdir();project='atomic-smoke-'+uuid.uuid4().hex[:8];mock=project+'-mock';port=18198
    version=(ROOT/'VERSION').read_text().strip() if (ROOT/'VERSION').exists() else '1.0.0'
    config={'project':project,'workspaceRoot':str(work),'provider':'http://mock-model:8000/v1','modelId':'smoke-model','uiPort':port,'executionBackend':'disabled','browserEnabled':False,'release':version}
    (data/'settings.json').write_text(json.dumps(config));(data/'compose.json').write_text(json.dumps(d.render(config,ROOT,data)));compose=['compose','--project-name',project,'--file',str(data/'compose.json')]
    try:
        d.lifecycle(base,'build',app_root=ROOT)
        d.command(compose+['up','--no-start','--no-build','--pull','never'])
        d.command(['run','--detach','--name',mock,'--network',project+'_front','--network-alias','mock-model','--read-only','--cap-drop','ALL','--user','65534:65534',d.BASES['python'],'python','-u','-c',MOCK])
        result=d.lifecycle(base,'start',timeout=40,app_root=ROOT)
        with urllib.request.urlopen('http://127.0.0.1:'+str(port)+'/client-config',timeout=5) as r:public=json.load(r)
        assert public['modelId']=='smoke-model' and public['workspaceRoot']==str(work)
        assert not public['capabilities']['execution'] and not public['capabilities']['browser']
        status=d.lifecycle(base,'status',app_root=ROOT);assert project in status['containers']
        d.lifecycle(base,'stop',app_root=ROOT)
        print(json.dumps({'passed':True,'checks':['actual core image build','own project start','provider mock readiness','alternate UI port','configured model and workspace','disabled feature gates','status','stop'],'model_used':'synthetic HTTP mock, no inference','existing_deployment_untouched':True},indent=2))
    finally:
        try:d.command(compose+['down'],60)
        except Exception:pass
        try:d.command(['rm','--force',mock])
        except Exception:pass
if __name__=='__main__':main()
