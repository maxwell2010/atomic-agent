"""Private Docker control plane; untrusted children run as nobody with Landlock/seccomp.
No project execution happens on Windows. Source is copied from read-only /input to RAM.
"""
import collections,ctypes,ctypes.util,errno,http.server,json,os,re,secrets,shutil,signal,stat,subprocess,sys,threading,time,urllib.parse

RUNTIME=os.environ.get('RUNTIME','python')
JOBS=collections.OrderedDict();LOCK=threading.RLock();BUSY=threading.Lock()
MAX_OUTPUT=65536
LIBC=ctypes.CDLL(None,use_errno=True)
O_DIR=os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW

def components(value,optional=False):
    if optional and value in ('','.'):return []
    if not isinstance(value,str) or not value or len(value)>400 or value.startswith('/') or any(c in value for c in ('\\',':',',','\x00')):raise ValueError('Relative paths only')
    seq=value.split('/')
    for p in seq:
        if p in ('','.','..') or p.endswith((' ','.')) or p.casefold()=='.atomic-trash' or any(ord(c)<32 for c in p) or re.search(r'[<>"|?*]',p):raise ValueError('Unsafe path component')
        if re.match(r'^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$)',p,re.I):raise ValueError('Reserved path')
    return seq

def command(obj,work):
    runtime=obj.get('runtime',RUNTIME);task=obj.get('task');entry=obj.get('entry','');seq=components(entry,True)
    if runtime!=RUNTIME or runtime not in ('python','node','go','rust','typescript') or task not in ('script','check','test'):raise ValueError('Unsupported runtime/task')
    args=obj.get('args',[])
    if not isinstance(args,list) or len(args)>16 or any(not isinstance(a,str) or len(a)>500 or '\x00' in a for a in args):raise ValueError('Invalid script args')
    if task!='script' and args:raise ValueError('Only script task accepts args')
    if task=='script' and runtime in ('python','node','typescript') or runtime=='node' and task=='check':
        if not seq:raise ValueError('Entry file required')
        if runtime=='python' and not entry.endswith('.py'):raise ValueError('Python entry must end in .py')
        if runtime=='node' and not entry.endswith(('.js','.mjs','.cjs')):raise ValueError('Node entry required')
    if runtime=='python':
        if task=='script':return ['python3','-B','-u',work+'/'+entry,*args]
        return ['python3','-m','compileall','-q',work] if task=='check' else ['python3','-m','unittest','discover','-s',work,'-p','test*.py']
    if runtime=='node':
        if task=='script':return ['node',work+'/'+entry,*args]
        return ['node','--check',work+'/'+entry] if task=='check' else ['node','--test']
    if runtime=='go':return ['go','run','.',*args] if task=='script' else ['go','test','./...'] if task=='test' else ['go','build','./...']
    if runtime=='rust':return ['cargo',{'script':'run','check':'check','test':'test'}[task],'--offline',*(['--',*args] if task=='script' and args else [])]
    if task=='script':
        if not seq or not entry.endswith('.ts'):raise ValueError('TypeScript entry .ts required')
        return ['node','/runner/typescript-run.js',entry,*args]
    return ['node','/runner/typescript-run.js','--check'] if task=='check' else ['node','/runner/typescript-test.js']

def copy_project(project,target):
    fd=os.open('/input',O_DIR);count=0;total=0
    try:
        for part in components(project):
            new=os.open(part,O_DIR,dir_fd=fd);os.close(fd);fd=new
        def copy_dir(source,dest,depth):
            nonlocal count,total
            if depth>40:raise ValueError('Project too deep')
            for name in sorted(os.listdir(source)):
                components(name);count+=1
                if count>20000:raise ValueError('Project limit: 20000 entries')
                s=os.stat(name,dir_fd=source,follow_symlinks=False)
                if stat.S_ISDIR(s.st_mode):
                    sub=os.open(name,O_DIR,dir_fd=source);dst=dest+'/'+name;os.mkdir(dst,0o755)
                    try:copy_dir(sub,dst,depth+1)
                    finally:os.close(sub)
                    os.chown(dst,65534,65534)
                elif stat.S_ISREG(s.st_mode) and s.st_nlink==1:
                    sourcefile=os.open(name,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK,dir_fd=source)
                    try:
                        current=os.fstat(sourcefile)
                        if not stat.S_ISREG(current.st_mode) or current.st_nlink!=1:raise ValueError('Unsafe file')
                        if current.st_size>128*1024*1024-total:raise ValueError('Project limit: 128 MiB')
                        with open(dest+'/'+name,'xb') as out:
                            while True:
                                chunk=os.read(sourcefile,65536)
                                if not chunk:break
                                total+=len(chunk)
                                if total>128*1024*1024:raise ValueError('Project limit: 128 MiB')
                                out.write(chunk)
                        os.chmod(dest+'/'+name,0o644);os.chown(dest+'/'+name,65534,65534)
                    finally:os.close(sourcefile)
                else:raise ValueError('Links and special files are not allowed')
        copy_dir(fd,target,0);os.chown(target,65534,65534)
        return count,total
    finally:os.close(fd)

def landlock(work,temp):
    # Linux generic syscall numbers on supported x86_64/aarch64 Docker kernels.
    abi=LIBC.syscall(444,0,0,1)
    if abi<3:raise RuntimeError('Landlock ABI 3 or newer is required; execution refused')
    rights=(1<<(15 if abi>=3 else 14 if abi>=2 else 13))-1
    class Ruleset(ctypes.Structure):_fields_=[('handled_access_fs',ctypes.c_uint64)]
    class Beneath(ctypes.Structure):
        _pack_=1
        _fields_=[('allowed_access',ctypes.c_uint64),('parent_fd',ctypes.c_int32)]
    rule=Ruleset(rights);fd=LIBC.syscall(444,ctypes.byref(rule),ctypes.sizeof(rule),0)
    if fd<0:raise OSError(ctypes.get_errno(),'Landlock ruleset failed')
    try:
        read=(1<<0)|(1<<2)|(1<<3)
        # /input, /scratch parent and other jobs intentionally have no rule.
        paths=[(p,read) for p in ('/usr','/lib','/lib64','/bin','/sbin','/etc','/proc','/sys','/runner') if os.path.exists(p)]
        paths += [('/dev',rights),(work,rights),(temp,rights)]
        for path,access in paths:
            pfd=os.open(path,os.O_PATH|os.O_CLOEXEC)
            try:
                b=Beneath(access,pfd)
                if LIBC.syscall(445,fd,1,ctypes.byref(b),0)<0:raise OSError(ctypes.get_errno(),'Landlock path failed: '+path)
            finally:os.close(pfd)
        if LIBC.syscall(446,fd,0)<0:raise OSError(ctypes.get_errno(),'Landlock restrict failed')
    finally:os.close(fd)

def restrict_child(work,temp,cmd):
    import resource
    lib=ctypes.CDLL(ctypes.util.find_library('seccomp') or 'libseccomp.so.2',use_errno=True)
    lib.seccomp_init.restype=ctypes.c_void_p
    lib.seccomp_rule_add.argtypes=[ctypes.c_void_p,ctypes.c_uint32,ctypes.c_int,ctypes.c_uint]
    lib.seccomp_load.argtypes=[ctypes.c_void_p];lib.seccomp_release.argtypes=[ctypes.c_void_p]
    lib.seccomp_syscall_resolve_name.argtypes=[ctypes.c_char_p];lib.seccomp_syscall_resolve_name.restype=ctypes.c_int
    ctx=lib.seccomp_init(0x7fff0000)
    if not ctx:raise RuntimeError('seccomp initialization failed')
    deny=('socket','connect','accept','accept4','bind','listen','ptrace','process_vm_readv','process_vm_writev','setsid','setpgid','unshare','setns','mount','umount2','pivot_root','chroot','bpf','perf_event_open','userfaultfd','kexec_load','kexec_file_load','io_uring_setup','io_uring_enter','io_uring_register')
    for name in deny:
        number=lib.seccomp_syscall_resolve_name(name.encode())
        if number>=0 and lib.seccomp_rule_add(ctx,0x50000|errno.EPERM,number,0)!=0:raise RuntimeError('seccomp rule failed')
    # Anonymous Unix pairs support runtime child-process IPC without any address,
    # listener or connection to the control service or outside the container.
    class Compare(ctypes.Structure):_fields_=[('arg',ctypes.c_uint),('op',ctypes.c_uint),('a',ctypes.c_uint64),('b',ctypes.c_uint64)]
    lib.seccomp_rule_add_array.argtypes=[ctypes.c_void_p,ctypes.c_uint32,ctypes.c_int,ctypes.c_uint,ctypes.POINTER(Compare)]
    number=lib.seccomp_syscall_resolve_name(b'socketpair');comparison=Compare(0,1,1,0) # SCMP_CMP_NE, AF_UNIX=1
    if number<0 or lib.seccomp_rule_add_array(ctx,0x50000|errno.EPERM,number,1,ctypes.byref(comparison))!=0:raise RuntimeError('seccomp socketpair rule failed')
    os.setgroups([]);os.setresgid(65534,65534,65534);os.setresuid(65534,65534,65534)
    resource.setrlimit(resource.RLIMIT_NPROC,(1024,1024));resource.setrlimit(resource.RLIMIT_FSIZE,(64*1024*1024,64*1024*1024));resource.setrlimit(resource.RLIMIT_NOFILE,(256,256));resource.setrlimit(resource.RLIMIT_CORE,(0,0))
    if LIBC.prctl(38,1,0,0,0)!=0:raise OSError(ctypes.get_errno(),'no_new_privs failed')
    landlock(work,temp)
    if lib.seccomp_load(ctx)!=0:raise RuntimeError('seccomp filter load failed')
    lib.seccomp_release(ctx)
    os.chdir(work);os.execvpe(cmd[0],cmd,os.environ)

def public(job):return {k:v for k,v in job.items() if k not in ('raw','cancel','started','process')}|{'output':job['raw'].decode('utf-8','replace')}

def worker(jobid,obj):
    job=JOBS[jobid];work='/scratch/'+jobid;temp='/tmp/'+jobid;process=None
    try:
        os.mkdir(work,0o755);os.mkdir(temp,0o755);os.chown(temp,65534,65534)
        count,size=copy_project(obj['project'],work);job['copied_files']=count;job['copied_bytes']=size
        cmd=command(obj,work)
        if obj['task']=='script' and RUNTIME in ('python','node','typescript') or RUNTIME=='node' and obj['task']=='check':
            if not os.path.isfile(work+'/'+obj['entry']):raise ValueError('Entry does not exist')
        if job['cancel'].is_set():raise ValueError('Cancelled before start')
        env={'PATH':'/usr/local/cargo/bin:/usr/local/go/bin:/usr/local/bin:/usr/bin:/bin','HOME':temp,'TMPDIR':temp,'ATOMIC_WORKSPACE':work,'ATOMIC_TMP_DIR':temp,'LANG':'C.UTF-8','PYTHONPYCACHEPREFIX':temp+'/pycache','NODE_OPTIONS':'--max-old-space-size=256','GOMAXPROCS':'2','GOFLAGS':'-p=2','CARGO_BUILD_JOBS':'2','RAYON_NUM_THREADS':'2','GOPROXY':'off','GOSUMDB':'off','GOCACHE':temp+'/go-cache','GOPATH':temp+'/go','GOTOOLCHAIN':'local','CARGO_NET_OFFLINE':'true','CARGO_HOME':temp+'/cargo','CARGO_TARGET_DIR':temp+'/target','RUSTUP_HOME':'/usr/local/rustup'}
        process=subprocess.Popen([sys.executable,'-I',__file__,'--child',work,temp,json.dumps(cmd)],stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,env=env,close_fds=True,start_new_session=True)
        job['status']='running'
        def capture():
            try:
                while True:
                    data=os.read(process.stdout.fileno(),4096)
                    if not data:break
                    with LOCK:
                        room=MAX_OUTPUT-len(job['raw']);job['raw']+=data[:max(0,room)]
                        if len(data)>room:job['output_limited']=True;job['cancel'].set()
            except OSError:pass
        reader=threading.Thread(target=capture,daemon=True);reader.start();start=time.monotonic()
        while process.poll() is None:
            if job['cancel'].wait(.1):break
            if time.monotonic()-start>=60:job['timed_out']=True;break
        # Kill all descendants even if the primary child exited early. Seccomp denies escaping this group.
        try:os.killpg(process.pid,signal.SIGKILL)
        except ProcessLookupError:pass
        process.wait(timeout=5);reader.join(timeout=3);job['exit_code']=process.returncode;job['status']='finished'
    except BaseException as e:job['status']='error';job['error']=str(e)[:1200]
    finally:
        try:
            if process:
                try:os.killpg(process.pid,signal.SIGKILL)
                except ProcessLookupError:pass
                try:process.wait(timeout=5)
                except subprocess.TimeoutExpired:pass
                if process.stdout:process.stdout.close()
            for path in (work,temp):
                try:shutil.rmtree(path)
                except FileNotFoundError:pass
                except OSError as e:job['cleanup_error']=str(e)[:300]
        finally:
            with LOCK:job['duration_s']=round(time.monotonic()-job['started'],2);job['done']=True
            BUSY.release()

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args):pass
    def respond(self,status,obj):
        data=json.dumps(obj,ensure_ascii=False).encode();self.send_response(status);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.send_header('Cache-Control','no-store');self.end_headers();self.wfile.write(data)
    def do_GET(self):
        if self.path=='/health':
            with LOCK:
                health={'service':'atomic-runner','runtime':RUNTIME,'ready':True,'busy':BUSY.locked(),'active_jobs':sum(1 for job in JOBS.values() if not job.get('done',False))}
            self.respond(200,health);return
        self.respond(404,{'error':'Unknown endpoint'})
    def do_POST(self):
        try:
            self.connection.settimeout(15);n=int(self.headers.get('Content-Length','0'))
            if not 0<n<=32768:raise ValueError('Invalid request length')
            raw=self.rfile.read(n)
            if len(raw)!=n:raise ValueError('Incomplete body')
            obj=json.loads(raw)
            if not isinstance(obj,dict):raise ValueError('Object required')
            with LOCK:
                if self.path=='/run':
                    components(obj.get('project'));command(obj,'/scratch/validation')
                    if not BUSY.acquire(False):self.respond(409,{'error':'Runtime is busy'});return
                    jobid=secrets.token_hex(16)
                    job={'id':jobid,'runtime':RUNTIME,'project':obj['project'],'task':obj['task'],'status':'starting','done':False,'exit_code':None,'raw':b'','cancel':threading.Event(),'started':time.monotonic(),'timed_out':False,'output_limited':False,'execution_workspace':'bounded RAM copy; host source read-only'}
                    JOBS[jobid]=job
                    while len(JOBS)>30:JOBS.popitem(last=False)
                    threading.Thread(target=worker,args=(jobid,obj),daemon=True).start();result=public(job)
                elif self.path in ('/status','/cancel'):
                    key=obj.get('id',obj.get('job_id',''));job=JOBS.get(key)
                    if not job:raise ValueError('Unknown job')
                    if self.path=='/cancel':job['cancel'].set()
                    result=public(job)
                else:self.respond(404,{'error':'Unknown endpoint'});return
            self.respond(200,result)
        except (ValueError,OSError,TypeError) as e:self.respond(400,{'error':str(e)[:1200]})

if __name__=='__main__':
    if len(sys.argv)>1 and sys.argv[1]=='--child':restrict_child(sys.argv[2],sys.argv[3],json.loads(sys.argv[4]))
    else:http.server.ThreadingHTTPServer(('0.0.0.0',8091),Handler).serve_forever()
