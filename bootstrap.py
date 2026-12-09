"""Read-only quickstart discovery and explicit vendor/artifact preparation."""
import argparse,hashlib,json,os,pathlib,re,shutil,socket,subprocess,sys,urllib.request,time,stat
ROOT=pathlib.Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT));sys.dont_write_bytecode=True
import deployment
KNOWN_PORTS=(8088,1234,11434,9000)
def catalog():return json.loads((ROOT/'bootstrap-catalog.json').read_text())
def free_port(start=8088):
    for port in range(start,start+32):
        sock=socket.socket()
        try:sock.bind(('127.0.0.1',port));return port
        except OSError:pass
        finally:sock.close()
    raise ValueError('No free local UI port in the configured small range')
def probe(port):
    try:
        with urllib.request.urlopen('http://127.0.0.1:'+str(port)+'/v1/models',timeout=1) as response:
            data=response.read(131073)
        if len(data)>131072:return None
        models=json.loads(data).get('data',[])
        for model in models[:100]:
            ident=model.get('id')
            if isinstance(ident,str) and re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}',ident):return ident
    except Exception:pass
    return None
def discover():
    base=pathlib.Path(os.environ.get('LOCALAPPDATA') or pathlib.Path.home()/'.local'/'share')/'AtomicAgent'
    ui=free_port();provider=None
    for port in KNOWN_PORTS:
        model=probe(port)
        if model:
            if ui==port:ui=free_port(port+1)
            provider={'baseUrl':'http://host.docker.internal:'+str(port)+'/v1','modelId':model,'providerLoopbackHost':True,'discoveredVia':'http://127.0.0.1:'+str(port)+'/v1/models','containerReachability':'requires deployment readiness check'};break
    installed=bool(deployment.find_docker());running=False
    if installed:
        try:running=deployment.command(['info','--format','{{.OSType}}'],10).strip()=='linux'
        except Exception:pass
    return {'state':'ready-candidate' if provider and running else 'docker-required' if not running else 'model-selection-required','defaults':{'installRoot':str(base/'app'),'dataDir':str(base/'data'),'workspaceRoot':str(pathlib.Path.home()/'AtomicProjects'),'uiPort':ui,'project':'atomic-agent','executionBackend':'docker','browserEnabled':True},'provider':provider,'docker':{'installed':installed,'running':running},'fallback':catalog(),'downloads':False,'software_installed':False,'limitations':'Only four known loopback OpenAI-compatible endpoints are queried; no arbitrary network or port scanning. Discovered model availability and Docker reachability are confirmed later by start health checks. If no server is found, the first-run model picker must be shown; never claim an installed model exists.'}
def ensure_docker():
    if deployment.find_docker():
        try:
            if deployment.command(['info','--format','{{.OSType}}'],5).strip()=='linux':return {'state':'ready','installation_started':False}
        except Exception:pass
        desktop=pathlib.Path(os.environ.get('ProgramFiles',''))/'Docker'/'Docker'/'Docker Desktop.exe'
        if os.name=='nt' and desktop.is_file():
            subprocess.Popen([str(desktop)],creationflags=getattr(subprocess,'CREATE_NO_WINDOW',0))
            deadline=time.monotonic()+120
            while time.monotonic()<deadline:
                try:
                    if deployment.command(['info','--format','{{.OSType}}'],5).strip()=='linux':return {'state':'ready','installation_started':False,'desktop_started':True}
                except Exception:pass
                time.sleep(2)
        return {'state':'docker-engine-not-ready','installation_started':False,'next':'Complete Docker Desktop startup, WSL/virtualization or vendor license prompts, then retry.'}
    winget=shutil.which('winget') if os.name=='nt' else None
    if not winget:return {'state':'manual-vendor-install-required','url':'https://docs.docker.com/desktop/setup/install/windows-install/','installation_started':False}
    subprocess.Popen([winget,'install','--id','Docker.DockerDesktop','--exact','--source','winget','--interactive'],creationflags=getattr(subprocess,'CREATE_NEW_CONSOLE',0))
    return {'state':'awaiting-vendor-installer','installation_started':True,'note':'Complete the vendor installer, license prompts and any Windows approval yourself, then retry. No license acceptance or UAC bypass is automated.'}
def download_verified(item,target):
    url=item['url'];name=pathlib.Path(target)
    if not (url.startswith('https://huggingface.co/Qwen/') or url.startswith('https://github.com/ggml-org/llama.cpp/releases/download/')):raise ValueError('Artifact origin is not in the curated catalog allowlist')
    if not re.fullmatch('[0-9a-f]{64}',item['sha256']) or not 0<item['bytes']<2*1024**3:raise ValueError('Invalid artifact pin')
    name.parent.mkdir(parents=True,exist_ok=True)
    deployment.safe_directory(name.parent)
    for existing in (name,name.with_suffix(name.suffix+'.part')):
        if existing.exists() or existing.is_symlink():
            s=os.lstat(existing)
            if not stat.S_ISREG(s.st_mode) or stat.S_ISLNK(s.st_mode) or s.st_nlink!=1 or getattr(s,'st_file_attributes',0)&0x400:raise ValueError('Artifact links/special files are forbidden')
    def verified(path):
        if not path.exists() or path.stat().st_size!=item['bytes']:return False
        digest=hashlib.sha256()
        with path.open('rb') as stream:
            for block in iter(lambda:stream.read(1024*1024),b''):digest.update(block)
        return digest.hexdigest()==item['sha256']
    if name.exists():
        if verified(name):return {'verified':True,'path':str(name),'sha256':item['sha256'],'reused':True}
        raise ValueError('Existing artifact has wrong hash; choose a fresh cache or review the file')
    if shutil.disk_usage(name.parent).free<item['bytes']+512*1024**2:raise ValueError('Insufficient free disk for verified download')
    part=name.with_suffix(name.suffix+'.part');offset=part.stat().st_size if part.exists() else 0
    if offset==item['bytes'] and verified(part):os.replace(part,name);return {'verified':True,'path':str(name),'sha256':item['sha256'],'resumed':True}
    if offset>item['bytes']:raise ValueError('Invalid partial download size')
    req=urllib.request.Request(url,headers={'Range':'bytes='+str(offset)+'-'} if offset else {})
    with urllib.request.urlopen(req,timeout=30) as response:
        if offset and response.status!=206:offset=0
        if offset and not response.headers.get('Content-Range','').startswith('bytes '+str(offset)+'-'):raise ValueError('Invalid resume response')
        with part.open('ab' if offset else 'wb') as stream:
            size=offset
            while True:
                chunk=response.read(1024*1024)
                if not chunk:break
                size+=len(chunk)
                if size>item['bytes']:raise ValueError('Download exceeded pinned size')
                stream.write(chunk)
    digest=hashlib.sha256()
    with part.open('rb') as stream:
        for chunk in iter(lambda:stream.read(1024*1024),b''):digest.update(chunk)
    if part.stat().st_size!=item['bytes'] or digest.hexdigest()!=item['sha256']:raise ValueError('Artifact size/hash verification failed; not activated')
    os.replace(part,name);return {'verified':True,'path':str(name),'sha256':item['sha256']}
def fetch_model(cache):
    selected=catalog();cache=deployment.safe_directory(pathlib.Path(cache).expanduser().absolute());ancestor=cache
    while not ancestor.exists():ancestor=ancestor.parent
    if shutil.disk_usage(ancestor).free<selected['minimumFreeDiskBytes']:raise ValueError('At least 2 GiB free disk is required')
    result=[download_verified(selected['smallCpuModel'],cache/'Qwen3-0.6B-Q8_0.gguf'),download_verified(selected['linuxCpuRuntime'],cache/'llama-linux-cpu.tar.gz')]
    return {'state':'managed-model-ready','provider':{'baseUrl':'http://managed-model:8080/v1','modelId':'local-cpu-model','managedModel':True,'modelPath':result[0]['path'],'runtimeArchive':result[1]['path']},'artifacts':result,'backend_started':False,'license':selected['smallCpuModel']['license'],'next':'Prepare/build/start the managed Docker service; no native host program is executed.'}
if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--mode',choices=['discover','ensure-docker','catalog','fetch-model','ensure-model'],default='discover');p.add_argument('--cache-dir');a=p.parse_args()
    try:
        if a.mode in ('fetch-model','ensure-model') and not a.cache_dir:raise ValueError('--cache-dir is required')
        result=discover() if a.mode=='discover' else ensure_docker() if a.mode=='ensure-docker' else fetch_model(a.cache_dir) if a.mode in ('fetch-model','ensure-model') else catalog()
        print(json.dumps(result,indent=2))
    except Exception as e:print(json.dumps({'error':str(e),'backend_started':False}));raise SystemExit(1)
