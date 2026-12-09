"""Opt-in real Docker apply/restart/rollback E2E using a signed release and synthetic old fixture.

No installed user application, model, credentials or projects are used. Artifacts must
already exist: this script never publishes releases or downloads model weights.
"""
import argparse
import hashlib
import json
import pathlib
import sys
import tempfile
import time
import urllib.request
import uuid

ROOT=pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT))
import updater as u
import deployment as d

MOCK='''import http.server,json
class H(http.server.BaseHTTPRequestHandler):
 def do_GET(self):
  data={'status':'ok','loaded':True} if self.path=='/health' else {'data':[{'id':'update-smoke-model'}]}
  body=json.dumps(data).encode();self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
 def log_message(self,*args):pass
http.server.ThreadingHTTPServer(('0.0.0.0',8000),H).serve_forever()
'''

def sha(data):return hashlib.sha256(data).hexdigest()

def main(argv=None):
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive',required=True);parser.add_argument('--manifest',required=True);parser.add_argument('--signature',required=True)
    parser.add_argument('--port',type=int,default=18195)
    args=parser.parse_args(argv)
    if not 1024<=args.port<=65535:raise ValueError('Invalid smoke port')
    archive_path=pathlib.Path(args.archive);manifest_path=pathlib.Path(args.manifest);signature_path=pathlib.Path(args.signature)
    archive=archive_path.read_bytes();raw=manifest_path.read_bytes();signature=signature_path.read_bytes()
    identity=u.strict_json(raw);new_version=identity['version'];u.version(new_version)
    prefix='AtomicAgent-'+new_version+'-windows-x64'
    manifest=u.trusted_manifest(new_version,prefix,raw,signature)
    base=pathlib.Path(tempfile.mkdtemp(prefix='atomic-update-smoke-'))
    install=base/'install';install.mkdir();(install/'versions').mkdir()
    data=base/'data';data.mkdir();work=base/'projects';work.mkdir()
    sentinel=work/'sentinel.txt';sentinel.write_text('Project sentinel must survive real apply and rollback.\n',encoding='utf-8')
    sentinel_hash=sha(sentinel.read_bytes())
    project='atomic-update-smoke-'+uuid.uuid4().hex[:8];mock=project+'-mock';old_version='0.1.0'
    if u.version(new_version)<=u.version(old_version):raise ValueError('Smoke requires a release newer than synthetic 0.1.0')
    old=u.extract_verified(archive,manifest,install/'versions'/old_version)
    # Explicitly synthetic installed baseline: the archive signature authenticates
    # source first; only fixture VERSION and its internal integrity entry change.
    (old/'VERSION').write_text(old_version+'\n',encoding='utf-8')
    internal=json.loads((old/'manifest.json').read_text(encoding='utf-8'))
    for item in internal['files']:
        if item['path']=='VERSION':item.update(sha256=sha((old/'VERSION').read_bytes()),bytes=(old/'VERSION').stat().st_size)
    (old/'manifest.json').write_text(json.dumps(internal,indent=2),encoding='utf-8')
    u.verify_installed(old)
    u.atomic(install/'current.json',{'version':old_version,'path':'versions/'+old_version})
    config={'project':project,'workspaceRoot':str(work),'provider':'http://mock-model:8000/v1','modelId':'update-smoke-model','modelLabel':'Update smoke fixture','uiPort':args.port,'executionBackend':'disabled','browserEnabled':False,'release':old_version,'autoUpdates':True}
    u.atomic(data/'settings.json',config);settings_hash=sha((data/'settings.json').read_bytes())
    u.atomic(data/'compose.json',d.render(config,old,data))
    origin='http://127.0.0.1:'+str(args.port)
    checks=[]
    def event(stage):print(json.dumps({'stage':stage,'project':project,'fixture':str(base)}),flush=True)
    def request(method,path,obj=None,token=None):
        headers={'Content-Type':'application/json'}
        if token:headers['X-Workspace-Token']=token
        req=urllib.request.Request(origin+path,json.dumps(obj).encode() if obj is not None else None,headers,method=method)
        with urllib.request.urlopen(req,timeout=10) as response:return json.load(response)
    def workspace_list():
        session=request('GET','/workspace/session')
        status=request('GET','/workspace/update-status',token=session['token'])
        assert status['idle'] and not status['maintenance'],status
        result=request('POST','/workspace/tool',{'action':'list','path':'.'},session['token'])
        assert any(item.get('name')=='sentinel.txt' for item in result.get('entries',[])),result
        return status
    assets={prefix+'.manifest.json':raw,prefix+'.manifest.sig':signature,prefix+'.zip':archive}
    ids={str(i):name for i,name in enumerate(assets,1)}
    metadata={'tag_name':'v'+new_version,'draft':False,'prerelease':False,'assets':[{'name':name,'size':len(assets[name]),'url':'https://api.github.com/repos/'+u.REPOSITORY+'/releases/assets/'+ident} for ident,name in ids.items()]}
    def transport(url,limit,token=None,accept=None):
        if url.endswith('/releases/latest'):payload=json.dumps(metadata).encode()
        else:payload=assets[ids[url.rsplit('/',1)[1]]]
        assert len(payload)<=limit
        return payload
    compose=['compose','--project-name',project,'--file',str(data/'compose.json')]
    try:
        event('build-synthetic-old');d.lifecycle(install,'build',app_root=old,data_dir=data)
        d.command(compose+['up','--no-start','--no-build','--pull','never'])
        d.command(['run','--detach','--name',mock,'--network',project+'_front','--network-alias','mock-model','--read-only','--cap-drop','ALL','--user','65534:65534',d.BASES['python'],'python','-u','-c',MOCK])
        event('start-synthetic-old');d.start_existing(data,old,timeout=45);workspace_list();checks.append('synthetic old Docker application ready')
        event('apply-signed-release');result=u.run('apply',install,data,transport=transport)
        assert result['status']=='updated' and result['version']==new_version,result
        assert u.current(install)[0]==new_version
        assert sha((data/'settings.json').read_bytes())==settings_hash
        assert sha(sentinel.read_bytes())==sentinel_hash
        workspace_list();checks.extend(['real RSA signature verification','actual signed archive extraction and candidate Docker build','maintenance startup lock activation and ACK','pointer activation','settings and project preserved'])
        candidate_compose=data/('compose-'+new_version+'.json')
        api=d.command(['compose','--project-name',project,'--file',str(candidate_compose),'ps','--quiet','api']).strip()
        if not api or '\n' in api:raise ValueError('Unexpected own API container identity')
        event('restart-own-candidate-api');d.command(['restart',api],45)
        deadline=time.monotonic()+45
        while True:
            try:workspace_list();break
            except Exception:
                if time.monotonic()>deadline:raise
                time.sleep(1)
        checks.append('actual API container restart consumes ACK and remains unlocked')
        event('rollback-previous-release');result=u.run('rollback',install,data,transport=transport)
        assert result['status']=='updated' and result['version']==old_version,result
        assert u.current(install)[0]==old_version
        workspace_list()
        assert sha((data/'settings.json').read_bytes())==settings_hash and sha(sentinel.read_bytes())==sentinel_hash
        checks.extend(['actual Docker rollback to previous version','rollback startup ACK unlocked','project and settings unchanged after rollback'])
        report={'passed':True,'checks':checks,'fixture':str(base),'project':project,'port':args.port,'signedRelease':new_version,'syntheticBaseline':old_version,'existingApplicationsTouched':False,'modelInferenceCalls':0,'cleanVmCertified':False}
        (base/'update-smoke-result.json').write_text(json.dumps(report,indent=2),encoding='utf-8')
        print(json.dumps(report,indent=2),flush=True)
        return 0
    finally:
        # Exact unique fixture names only. Remove mock before its shared front network.
        try:d.command(['rm','--force',mock],30)
        except Exception:pass
        active=data/('compose-'+u.current(install)[0]+'.json')
        if not active.exists():active=data/'compose.json'
        try:d.command(['compose','--project-name',project,'--file',str(active),'down','--remove-orphans'],60)
        except Exception:pass

if __name__=='__main__':raise SystemExit(main())
