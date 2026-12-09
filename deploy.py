"""Check or prepare an independent core deployment. Does not install software or start Docker."""
import argparse,hashlib,json,os,pathlib,re,secrets,shutil,subprocess,sys
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parent))
sys.dont_write_bytecode=True
import deployment
from urllib.parse import urlsplit
ROOT=pathlib.Path(__file__).resolve().parent
def validate(a):
    if not re.fullmatch('[a-z][a-z0-9-]{2,30}',a.project):raise ValueError('Project name: 3-31 lowercase letters/digits/hyphens')
    for value in (a.workspace,a.install_dir):
        if not pathlib.Path(value).is_absolute() or any(c in value for c in ('\x00','\n','\r',',')):raise ValueError('Use absolute local install/workspace paths without commas or controls')
        path=pathlib.Path(value)
        if str(path).startswith(('\\\\','//')) or path.parent==path:raise ValueError('UNC/device paths and filesystem roots are forbidden')
        for parent in (path,*path.parents):
            if parent.exists() and (parent.is_symlink() or getattr(os.lstat(parent),'st_file_attributes',0)&0x400):raise ValueError('Reparse/symlink paths are unsupported')
    dest=pathlib.Path(a.install_dir).resolve();work=pathlib.Path(a.workspace).resolve()
    if dest==work or dest in work.parents or work in dest.parents:raise ValueError('Installation and projects must be separate, non-nested directories')
    u=urlsplit(a.provider)
    if u.scheme not in ('http','https') or not u.hostname or u.username or u.password or u.query or u.fragment or any(ord(c)<33 for c in a.provider):raise ValueError('Use HTTP/HTTPS provider base URL without credentials, query or fragment')
    if u.hostname in ('localhost','127.0.0.1','::1'):raise ValueError('Docker localhost points to the container; use an explicitly reachable model service, e.g. host.docker.internal')
    port=u.port or (443 if u.scheme=='https' else 80)
    if getattr(a,'provider_loopback_host',False) and u.hostname!='host.docker.internal':raise ValueError('Loopback relay is only allowed for host.docker.internal')
    if u.port is not None and not 1<=u.port<=65535:raise ValueError('Provider port must be 1-65535')
    if not 1024<=getattr(a,'ui_port',8088)<=65535:raise ValueError('UI port must be 1024-65535')
    label=getattr(a,'model_label',None)
    if label is not None and (not label.strip() or len(label)>120 or any(ord(c)<32 for c in label)):raise ValueError('Invalid model label')
    data=getattr(a,'data_dir',None)
    if data:
        if not pathlib.Path(data).is_absolute():raise ValueError('Data directory must be absolute')
        data=deployment.safe_directory(data)
        if data==dest or dest/'versions' in data.parents or data==work or data in work.parents or work in data.parents:raise ValueError('Data directory overlaps protected application or project directories')
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}',a.model):raise ValueError('Invalid model identifier')
    return u.hostname,port,dest,work
def verify_manifest():
    m=json.loads((ROOT/'manifest.json').read_text())
    expected=set()
    for f in m['files']:
        relative=pathlib.PurePosixPath(f['path'])
        if relative.is_absolute() or '..' in relative.parts or '\\' in f['path']:raise ValueError('Unsafe manifest path')
        path=ROOT/f['path']
        if path.is_symlink() or any(p.is_symlink() for p in path.parents if p!=ROOT.parent) or not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest()!=f['sha256']:raise ValueError('Manifest mismatch: '+f['path'])
        if relative.parts[0]=='src':expected.add(path.resolve())
    actual=set()
    for path in (ROOT/'src').rglob('*'):
        if path.is_symlink():raise ValueError('Symlink in source package')
        if path.is_file():actual.add(path.resolve())
    if actual!=expected:raise ValueError('Unexpected or missing source files')
def prepare(a):
    host,port,dest,work=validate(a)
    if a.mode in ('build','start','stop','status'):
        return deployment.lifecycle(dest,a.mode,getattr(a,'timeout',180),getattr(a,'data_dir',None))
    verify_manifest()
    docker=deployment.find_docker()
    checks={'manifest':True,'docker_cli':bool(docker),'python':sys.version.split()[0],'platform':sys.platform,'mode':a.mode,'executionBackend':a.execution_backend,'model':a.model,'provider':a.provider,'workspace':str(work),'installation':str(dest),'downloads':False,'software_installed':False,'containers_started':False}
    if docker:
        r=subprocess.run([docker,'compose','version','--short'],capture_output=True,text=True,timeout=10);checks['compose']=r.stdout.strip() if r.returncode==0 else None
        try:
            r=subprocess.run([docker,'info','--format','{{.OSType}}'],capture_output=True,text=True,timeout=10);checks['docker_engine']=r.stdout.strip() if r.returncode==0 else None
        except subprocess.TimeoutExpired:checks['docker_engine']=None
    checks['prerequisites_ready']=bool(docker and checks.get('compose') and checks.get('docker_engine')=='linux')
    if a.mode=='check':return checks
    config=deployment.prepare(ROOT,a,dest,work)
    checks.update(prepared=True,release=config['release'],url='http://127.0.0.1:'+str(config['uiPort'])+'/')
    return checks
if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--mode',choices=['check','prepare','build','start','stop','status'],default='check');p.add_argument('--install-dir',required=True);p.add_argument('--workspace',required=True);p.add_argument('--provider',required=True);p.add_argument('--model',required=True);p.add_argument('--model-label');p.add_argument('--project',default='atomic-agent');p.add_argument('--execution-backend',choices=['disabled','docker'],default='disabled');p.add_argument('--browser-enabled',choices=['true','false'],default='false');p.add_argument('--ui-port',type=int,default=8088);p.add_argument('--provider-key-file');p.add_argument('--data-dir');p.add_argument('--provider-loopback-host',choices=['true','false'],default='false');p.add_argument('--managed-model',choices=['true','false'],default='false');p.add_argument('--managed-model-path');p.add_argument('--managed-runtime-archive');p.add_argument('--timeout',type=int,default=180)
    try:
        args=p.parse_args();args.browser_enabled=args.browser_enabled=='true';args.managed_model=args.managed_model=='true';args.provider_loopback_host=args.provider_loopback_host=='true';print(json.dumps(prepare(args),indent=2))
    except Exception as e:
        mode=getattr(locals().get('args'),'mode',None)
        print(json.dumps({'error':str(e),'operation':mode,'containers_started':None if mode=='start' else False,'software_installed':False}));raise SystemExit(1)
