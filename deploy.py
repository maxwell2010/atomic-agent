"""Check or prepare an independent core deployment. Does not install software or start Docker."""
import argparse,hashlib,json,os,pathlib,re,secrets,shutil,subprocess,sys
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
    if u.scheme!='http' or not u.hostname or u.username or u.password or u.path.rstrip('/')!='/v1' or u.query or u.fragment:raise ValueError('Current adapter supports only credential-free HTTP base URLs ending /v1. HTTPS/auth need the documented provider refactor.')
    if u.hostname in ('localhost','127.0.0.1','::1'):raise ValueError('Docker localhost points to the container; use an explicitly reachable model service, e.g. host.docker.internal')
    port=u.port or 80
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
    host,port,dest,work=validate(a);verify_manifest()
    docker=shutil.which('docker');checks={'manifest':True,'docker_cli':bool(docker),'python':sys.version.split()[0],'platform':sys.platform,'mode':a.mode,'executionBackend':a.execution_backend,'model':a.model,'provider':a.provider,'workspace':str(work),'installation':str(dest),'downloads':False,'software_installed':False,'containers_started':False}
    if docker:
        r=subprocess.run([docker,'compose','version','--short'],capture_output=True,text=True,timeout=10);checks['compose']=r.stdout.strip() if r.returncode==0 else None
    if a.execution_backend=='docker':raise ValueError('Runner deployment is not automated in this foundation. Use disabled; runner images/source are included for the documented integration work.')
    if a.mode=='check':return checks
    if dest.exists() and any(dest.iterdir()):raise ValueError('Installation destination must be absent or empty; existing installations are never overwritten')
    dest.mkdir(parents=True,exist_ok=True);work.mkdir(parents=True,exist_ok=True)
    shutil.copytree(ROOT/'src',dest/'src')
    # Secrets created for this target only. Never copied from the original machine.
    secret='BROWSER_PROXY_TOKEN='+secrets.token_urlsafe(48)+'\n'
    p=dest/'browser.env';p.write_text(secret,encoding='utf-8');os.chmod(p,0o600)
    config={'provider':a.provider,'modelId':a.model,'workspaceRoot':str(work),'executionBackend':'disabled','project':a.project,'features':{'browser':False,'execution':False},'status':'prepared-only; build/launch require explicit local review'}
    (dest/'settings.json').write_text(json.dumps(config,indent=2),encoding='utf-8')
    image=a.project+'-core:local'
    common={'image':image,'pull_policy':'never','user':'65534:65534','read_only':True,'cap_drop':['ALL'],'security_opt':['no-new-privileges:true'],'mem_limit':'256m','pids_limit':64}
    api={**common,'build':{'context':'./src'},'environment':{'UPSTREAM_HOST':host,'UPSTREAM_PORT':str(port),'MODEL_ID':a.model,'MODEL_LABEL':a.model,'WORKSPACE_ROOT':str(work),'EXECUTION_BACKEND':'disabled','BROWSER_ENABLED':'false'},'ports':['127.0.0.1:8088:8080'],'networks':['front','workspace-net'],'depends_on':['workspace']}
    workspace={**common,'command':['python','-I','/app/workspace_server.py'],'volumes':[{'type':'bind','source':str(work),'target':'/workspace'}],'networks':['workspace-net'],'dns':['127.0.0.1'],'tmpfs':['/tmp:rw,noexec,nosuid,size=16m']}
    compose={'services':{'api':api,'workspace':workspace},'networks':{'front':{},'workspace-net':{'internal':True}}}
    (dest/'compose.json').write_text(json.dumps(compose,indent=2),encoding='utf-8')
    checks['prepared']=True;checks['secret_created']=True;checks['warning']='Browser/execution omitted; no native executor. Docker required for core. Review docs before manually building/starting.'
    return checks
if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--mode',choices=['check','prepare'],default='check');p.add_argument('--install-dir',required=True);p.add_argument('--workspace',required=True);p.add_argument('--provider',required=True);p.add_argument('--model',required=True);p.add_argument('--project',default='atomic-agent');p.add_argument('--execution-backend',choices=['disabled','docker'],default='disabled')
    try:print(json.dumps(prepare(p.parse_args()),indent=2))
    except Exception as e:print(json.dumps({'error':str(e),'containers_started':False,'software_installed':False}));raise SystemExit(1)
