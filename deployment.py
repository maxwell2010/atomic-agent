"""Target-owned data, immutable application snapshots and explicit Docker lifecycle."""
import hashlib,json,os,pathlib,re,secrets,shutil,subprocess,time,urllib.request
BASES={'python':'python@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016','node':'node@sha256:be979e5523c76fa4d5ca4ebd3099078f220aa47ec39c48ad5b5df9314debd6eb','go':'golang@sha256:ce59b41415e2524ae99926fe1f37ce48ba8c194dcbd2a56a65436cdcefa2bd34','rust':'rust@sha256:e7e97f5b70b6b2ddad4aa07a235d2cf56863618ea254483aebf9e93fbac6f3bc'}
def find_docker():
    docker=None
    if os.name=='nt':
        candidate=pathlib.Path(os.environ['ProgramFiles'])/'Docker'/'Docker'/'resources'/'bin'/'docker.exe'
        if candidate.is_file():docker=str(candidate)
    if not docker:docker=shutil.which('docker')
    if docker and pathlib.Path(docker).resolve().parent==pathlib.Path.cwd().resolve():return None
    return docker
def command(args,timeout=60):
    docker=find_docker()
    if not docker:raise ValueError('Docker CLI is required; install/start Docker separately')
    r=subprocess.run([docker,*args],capture_output=True,text=True,timeout=timeout,creationflags=getattr(subprocess,'CREATE_NO_WINDOW',0))
    if r.returncode:raise ValueError('Docker command failed: '+r.stderr[-2000:])
    return r.stdout
def secure(path):
    if os.name=='nt':
        system=pathlib.Path(os.environ['SystemRoot'])/'System32'
        who=subprocess.run([str(system/'whoami.exe'),'/user','/fo','csv','/nh'],capture_output=True,text=True,check=True)
        match=re.search(r'S-1-\d+(?:-\d+)+',who.stdout)
        if not match:raise ValueError('Cannot identify target user for secret ACL')
        rights='(OI)(CI)(F)' if path.is_dir() else '(F)'
        r=subprocess.run([str(system/'icacls.exe'),str(path),'/inheritance:r','/grant:r','*'+match.group()+':'+rights,'*S-1-5-18:'+rights],capture_output=True,text=True)
        if r.returncode:raise ValueError('Secret ACL setup failed; optional services cannot start')
    else:os.chmod(path,0o700 if path.is_dir() else 0o600)
def atomic_json(path,value):
    temp=path.with_suffix(path.suffix+'.tmp');temp.write_text(json.dumps(value,indent=2),encoding='utf-8');os.replace(temp,path)
def safe_directory(path):
    path=pathlib.Path(path).absolute()
    if any(part in ('.','..') for part in path.parts) or path.parent==path or str(path).startswith(('\\\\','//')):raise ValueError('Unsafe application data path')
    for parent in (path,*path.parents):
        if parent.exists() and (parent.is_symlink() or getattr(os.lstat(parent),'st_file_attributes',0)&0x400):raise ValueError('Reparse/symlink directories are forbidden')
    return path
def release(root,target):
    digest=hashlib.sha256()
    for file in sorted((root/'src').rglob('*')):
        if file.is_file():digest.update(file.relative_to(root).as_posix().encode());digest.update(file.read_bytes())
    ident=(root/'VERSION').read_text().strip() if (root/'VERSION').exists() else '0.1.0-dev.'+digest.hexdigest()[:12]
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9.-]+)?',ident):raise ValueError('VERSION must be a safe semantic version')
    dest=target/'versions'/ident
    manifest=json.loads((root/'manifest.json').read_text())
    if dest.exists():
        for item in manifest['files']:
            path=dest/item['path']
            if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest()!=item['sha256']:raise ValueError('Version directory is immutable; bump VERSION before installing changed application files')
    else:
        dest.mkdir(parents=True)
        for item in manifest['files']:
            path=dest/item['path'];path.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(root/item['path'],path)
        shutil.copyfile(root/'manifest.json',dest/'manifest.json')
    return ident,dest
def settings(args,target,workspace):
    user=str(os.getuid())+':'+str(os.getgid()) if os.name!='nt' else '65534:65534'
    return {'version':1,'project':args.project,'workspaceRoot':str(workspace),'provider':args.provider,'modelId':args.model,'modelLabel':getattr(args,'model_label',None) or args.model,'uiPort':getattr(args,'ui_port',8088),'executionBackend':args.execution_backend,'browserEnabled':getattr(args,'browser_enabled',False),'serviceUser':user,'managedModel':getattr(args,'managed_model',False),'managedModelPath':getattr(args,'managed_model_path',None),'managedRuntimeArchive':getattr(args,'managed_runtime_archive',None),'release':None}
def render(config,app,data,startup_lease=None):
    project=config['project'];port=config['uiPort'];workspace=config['workspaceRoot'];src=str(app/'src')
    def base(image,memory='256m',pids=64):return {'image':project+'-'+image+':'+config['release'],'pull_policy':'never','read_only':True,'cap_drop':['ALL'],'security_opt':['no-new-privileges:true'],'user':config.get('serviceUser','65534:65534'),'mem_limit':memory,'pids_limit':pids,'logging':{'driver':'json-file','options':{'max-size':'5m','max-file':'2'}}}
    env={'PROVIDER_BASE_URL':config['provider'],'PROVIDER_LOOPBACK_HOST':str(config.get('providerLoopbackHost',False)).lower(),'MODEL_ID':config['modelId'],'MODEL_LABEL':config.get('modelLabel',config['modelId']),'WORKSPACE_ROOT':workspace,'EXECUTION_BACKEND':config['executionBackend'],'BROWSER_ENABLED':str(config['browserEnabled']).lower(),'UI_PORT':str(port)}
    api={**base('core'),'build':{'context':src},'environment':env,'ports':['127.0.0.1:'+str(port)+':8080'],'networks':['front','workspace-net'],'depends_on':['workspace']}
    if startup_lease is not None:
        if not re.fullmatch(r'[A-Za-z0-9_-]{32,128}',startup_lease):raise ValueError('Invalid startup lease')
        env['UPDATE_STARTUP_LEASE']=startup_lease
        env['UPDATE_STARTUP_ACK']='/update-control/'+hashlib.sha256(startup_lease.encode()).hexdigest()+'.json'
        api.setdefault('volumes',[]).append({'type':'bind','source':str(data/'update-control'),'target':'/update-control','read_only':True})
    if (data/'provider.key').exists() and config.get('providerKeyProvider')==config['provider']:
        env['PROVIDER_API_KEY_FILE']='/run/secrets/provider.key';api.setdefault('volumes',[]).append({'type':'bind','source':str(data/'provider.key'),'target':'/run/secrets/provider.key','read_only':True})
    services={'api':api,'workspace':{**base('core'),'command':['python','-I','/app/workspace_server.py'],'volumes':[{'type':'bind','source':workspace,'target':'/workspace'}],'networks':['workspace-net'],'dns':['127.0.0.1'],'tmpfs':['/tmp:rw,noexec,nosuid,size=16m']}}
    networks={'front':{},'workspace-net':{'internal':True}}
    if config.get('managedModel'):
        networks['model-net']={'internal':True};api['networks'].append('model-net');api['depends_on'].append('managed-model')
        env['PROVIDER_BASE_URL']='http://managed-model:8080/v1';env['PROVIDER_LOOPBACK_HOST']='false';env['MODEL_ID']='local-cpu-model';env['MODEL_CONTEXT_LIMIT']='4096';env['MODEL_OUTPUT_LIMIT']='2048'
        services['managed-model']={**base('managed-model','2g',128),'build':{'context':str(data/'model-build')},'platform':'linux/amd64','init':True,'cpus':4,'memswap_limit':'2g','volumes':[{'type':'bind','source':config['managedModelPath'],'target':'/models/model.gguf','read_only':True}],'tmpfs':['/tmp:rw,noexec,nosuid,size=64m'],'networks':['model-net'],'dns':['127.0.0.1']}
    if config['executionBackend']=='docker':
        networks['runner-net']={'internal':True};api['networks'].append('runner-net')
        for runtime in ['python','node','go','rust','typescript']:
            build={'context':src,'dockerfile':'runner-images/Dockerfile.runner','args':{'BASE':BASES.get(runtime,project+'-typescript-base:'+config['release'])}}
            service={**base('runner-'+runtime,'768m',128),'build':build,'user':'0:0','cap_add':['CHOWN','DAC_OVERRIDE','KILL','SETUID','SETGID'],'init':True,'cpus':2,'memswap_limit':'768m','tmpfs':['/scratch:rw,exec,nosuid,size=192m','/tmp:rw,exec,nosuid,size=128m'],'environment':{'RUNTIME':runtime},'volumes':[{'type':'bind','source':workspace,'target':'/input','read_only':True}],'networks':['runner-net'],'dns':['127.0.0.1']}
            services['runner-'+runtime]=service;api['depends_on'].append('runner-'+runtime)
    if config['browserEnabled']:
        networks.update({'browser-net':{'internal':True},'browser-egress-net':{'internal':True},'browser-front':{}});api['networks'].append('browser-net');api['depends_on'].append('browser')
        services['browser']={**base('browser','1536m',256),'build':{'context':src,'dockerfile':'browserDockerfile'},'user':'pwuser','security_opt':['no-new-privileges:true','seccomp='+str(app/'src'/'browser-seccomp-derived.json')],'env_file':[str(data/'browser.env')],'init':True,'cpus':2,'memswap_limit':'1536m','shm_size':'256m','tmpfs':['/tmp:rw,exec,nosuid,size=512m'],'depends_on':['browser-egress'],'networks':['browser-net','browser-egress-net']}
        services['browser-egress']={**base('browser-egress','128m',64),'build':{'context':src,'dockerfile':'browserEgressDockerfile'},'env_file':[str(data/'browser.env')],'init':True,'cpus':1,'networks':['browser-egress-net','browser-front']}
    return {'services':services,'networks':networks}
def refresh_managed_build(config,app,data):
    if not config.get('managedModel'):return
    archive=pathlib.Path(config['managedRuntimeArchive']);expected=json.loads((app/'bootstrap-catalog.json').read_text())['linuxCpuRuntime']
    if not archive.is_file() or archive.is_symlink() or archive.stat().st_nlink!=1 or archive.stat().st_size!=expected['bytes']:raise ValueError('Managed runtime cache invalid')
    if hashlib.sha256(archive.read_bytes()).hexdigest()!=expected['sha256']:raise ValueError('Managed runtime verification failed')
    build=data/'model-build';build.mkdir(exist_ok=True);shutil.copyfile(app/'src'/'managed-model'/'Dockerfile',build/'Dockerfile');shutil.copyfile(archive,build/'runtime.tar.gz')
def prepare(root,args,target,workspace):
    data=safe_directory(getattr(args,'data_dir',None) or target/'data');existing=data/'settings.json'
    if data==target or target/'versions' in data.parents:raise ValueError('Data directory must be outside application version directories')
    if data==workspace or data in workspace.parents or workspace in data.parents:raise ValueError('Application data and project workspace must not overlap')
    if target.exists() and any(target.iterdir()) and not existing.exists() and not (target/'current.json').exists():raise ValueError('Target contains unrelated files; choose a fresh directory')
    data.mkdir(parents=True,exist_ok=True);workspace.mkdir(parents=True,exist_ok=True)
    config=settings(args,target,workspace)
    config['providerLoopbackHost']=getattr(args,'provider_loopback_host',False)
    config['autoUpdates']=True
    if existing.exists():
        old=json.loads(existing.read_text())
        if old['project']!=config['project']:raise ValueError('Project identity cannot change in an existing installation')
        config['autoUpdates']=old.get('autoUpdates',True)
        if old.get('providerKeyProvider')==config['provider']:config['providerKeyProvider']=old['providerKeyProvider']
    ident,app=release(root,target);config['release']=ident
    launcher=app/'AtomicAgent.exe';stable=target/'AtomicAgent.exe'
    if launcher.is_file() and not stable.exists():shutil.copyfile(launcher,stable)
    if config['managedModel']:
        catalog=json.loads((root/'bootstrap-catalog.json').read_text())
        for field,key in [('managedModelPath','smallCpuModel'),('managedRuntimeArchive','linuxCpuRuntime')]:
            path=pathlib.Path(config[field] or '')
            safe_directory(path.parent)
            if not path.is_file() or path.is_symlink() or path.stat().st_nlink!=1:raise ValueError('Managed model artifact is missing or unsafe; run bootstrap ensure-model first')
            expected=catalog[key];digest=hashlib.sha256()
            with path.open('rb') as stream:
                for block in iter(lambda:stream.read(1024*1024),b''):digest.update(block)
            if path.stat().st_size!=expected['bytes'] or digest.hexdigest()!=expected['sha256']:raise ValueError('Managed model artifact failed pinned verification')
        refresh_managed_build(config,app,data)
    if config['browserEnabled']:
        secret=data/'browser.env'
        if secret.is_symlink():raise ValueError('Secret file is a link')
        if not secret.exists():
            with secret.open('x',encoding='utf-8') as stream:stream.write('BROWSER_PROXY_TOKEN='+secrets.token_urlsafe(48)+'\n')
        secure(secret)
    key=getattr(args,'provider_key_file',None)
    if key:
        value=pathlib.Path(key).read_text().strip()
        if not value or len(value)>8192 or any(ord(c)<32 for c in value):raise ValueError('Invalid provider secret')
        if not config['provider'].startswith('https://'):raise ValueError('Provider authentication requires HTTPS')
        if (data/'provider.key').is_symlink():raise ValueError('Secret file is a link')
        (data/'provider.key').write_text(value,encoding='utf-8');secure(data/'provider.key')
        config['providerKeyProvider']=config['provider']
    atomic_json(data/'settings.json',config);atomic_json(data/'compose.json',render(config,app,data))
    atomic_json(target/'current.json',{'version':ident,'path':'versions/'+ident})
    return config
def lifecycle(target,mode,timeout=180,data_dir=None,app_root=None):
    data=pathlib.Path(data_dir or target/'data');config=json.loads((data/'settings.json').read_text())
    active=(pathlib.Path(app_root)/'VERSION').read_text().strip() if app_root and (pathlib.Path(app_root)/'VERSION').exists() else (json.loads((target/'current.json').read_text())['version'] if (target/'current.json').exists() else config['release'])
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9.-]+)?',active):raise ValueError('Unsafe active version')
    config['release']=active;app=pathlib.Path(app_root) if app_root else target/'versions'/active
    composefile=data/('compose-'+active+'.json')
    if not composefile.exists():composefile=data/'compose.json'
    compose=['compose','--project-name',config['project'],'--file',str(composefile)]
    # Validate exactly this installation and its generated topology before mutations.
    actual=json.loads(composefile.read_text());startup_lease=actual.get('services',{}).get('api',{}).get('environment',{}).get('UPDATE_STARTUP_LEASE')
    expected=render(config,app,data,startup_lease=startup_lease)
    if actual!=expected:raise ValueError('Generated Compose changed; rerender with prepare before lifecycle operations')
    if mode=='build':
        refresh_managed_build(config,app,data)
        if config['executionBackend']=='docker':command(['build','--pull=false','-f',str(app/'src'/'runner-images'/'Dockerfile.typescript'),'-t',config['project']+'-typescript-base:'+config['release'],str(app/'src'/'runner-images')],900)
        command(compose+['build','--pull=false'],1800);return {'built':True,'project':config['project']}
    if mode=='stop':command(compose+['stop'],90);return {'stopped':True,'project':config['project']}
    if mode=='status':return {'project':config['project'],'containers':command(compose+['ps','--format','json']), 'url':'http://127.0.0.1:'+str(config['uiPort'])+'/'}
    if mode!='start':raise ValueError('Unknown lifecycle operation')
    # Fail before bringing up any containers if required images have not been built.
    for image in {service['image'] for service in expected['services'].values()}:command(['image','inspect',image],15)
    command(compose+['up','--detach','--no-build','--pull','never'],120)
    deadline=time.monotonic()+timeout;url='http://127.0.0.1:'+str(config['uiPort'])+'/health';last='not ready'
    while time.monotonic()<deadline:
        try:
            with urllib.request.urlopen(url,timeout=5) as r:health=json.load(r)
            if health.get('status')=='ok':return {'started':True,'ready':True,'url':url.removesuffix('health')}
            last=str(health)[:200]
        except Exception as e:last=str(e)[:200]
        time.sleep(1)
    raise ValueError('Containers started but provider readiness timed out: '+last+'. Use status/stop; no existing projects were removed.')

def busy_jobs(data_dir):
    config=json.loads((pathlib.Path(data_dir)/'settings.json').read_text());base='http://127.0.0.1:'+str(config['uiPort'])
    try:
        with urllib.request.urlopen(base+'/workspace/session',timeout=3) as r:token=json.load(r)['token']
        request=urllib.request.Request(base+'/workspace/update-status',headers={'X-Workspace-Token':token})
        with urllib.request.urlopen(request,timeout=3) as r:state=json.load(r)
        if not isinstance(state.get('idle'),bool):raise ValueError('Invalid update idle response')
        return {**state,'activeJobs':0 if state['idle'] else max(1,state.get('activeRequests',0)+len(state.get('busyRuntimes',[])))}
    except Exception as e:raise ValueError('Cannot prove the application is idle; update must wait or user must stop it explicitly: '+str(e)[:200])
def status_existing(data_dir,app_root):
    data=pathlib.Path(data_dir);return lifecycle(pathlib.Path(app_root).parents[1],'status',data_dir=data,app_root=app_root)
def stop_existing(data_dir,app_root):
    if busy_jobs(data_dir)['activeJobs']:raise ValueError('Active jobs prevent update')
    return lifecycle(pathlib.Path(app_root).parents[1],'stop',data_dir=data_dir,app_root=app_root)
def start_existing(data_dir,app_root,timeout=180,startup_lease=None):
    data=pathlib.Path(data_dir);app=pathlib.Path(app_root);config=json.loads((data/'settings.json').read_text())
    config['release']=(app/'VERSION').read_text().strip() if (app/'VERSION').exists() else app.name
    # Generated configuration is replaceable; user settings and projects are untouched.
    if startup_lease is not None:
        control=safe_directory(data/'update-control');control.mkdir(exist_ok=True);secure(control)
    compose=data/('compose-'+config['release']+'.json');atomic_json(compose,render(config,app,data,startup_lease=startup_lease))
    if startup_lease is not None:secure(compose)
    args=['compose','--project-name',config['project'],'--file',str(compose)]
    for image in {service['image'] for service in render(config,app,data,startup_lease=startup_lease)['services'].values()}:command(['image','inspect',image],15)
    command(args+['up','--detach','--no-build','--pull','never'],120)
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        try:
            with urllib.request.urlopen('http://127.0.0.1:'+str(config['uiPort'])+'/health',timeout=5) as r:health=json.load(r)
            if health.get('status')=='ok':return {'started':True,'ready':True,'version':config['release']}
        except Exception:pass
        time.sleep(1)
    raise ValueError('Candidate application did not become ready; caller must restore previous version')
def build_existing(data_dir,app_root):
    data=pathlib.Path(data_dir);app=pathlib.Path(app_root);config=json.loads((data/'settings.json').read_text());config['release']=(app/'VERSION').read_text().strip() if (app/'VERSION').exists() else app.name
    compose=data/('compose-'+config['release']+'.json');atomic_json(compose,render(config,app,data));args=['compose','--project-name',config['project'],'--file',str(compose)]
    command(args+['config','--quiet'],30)
    refresh_managed_build(config,app,data)
    if config['executionBackend']=='docker':command(['build','--pull=false','-f',str(app/'src'/'runner-images'/'Dockerfile.typescript'),'-t',config['project']+'-typescript-base:'+config['release'],str(app/'src'/'runner-images')],900)
    command(args+['build','--pull=false'],1800);return {'built':True,'version':config['release']}
