"""Windows release updater. Verify publisher signature before trusting release metadata/code."""
import argparse,contextlib,hashlib,http.client,importlib.util,json,os,pathlib,re,secrets,stat,subprocess,sys,tempfile,time,urllib.error,urllib.parse,urllib.request,zipfile
ROOT=pathlib.Path(__file__).resolve().parent
sys.dont_write_bytecode=True
REPOSITORY='maxwell2010/atomic-agent'
MAX_ARCHIVE=128*1024*1024
MAX_UNPACKED=384*1024*1024
class UpdateError(ValueError):pass
def version(value):
 if not isinstance(value,str) or not re.fullmatch(r'(?:0|[1-9][0-9]{0,4})\.(?:0|[1-9][0-9]{0,4})\.(?:0|[1-9][0-9]{0,4})',value):raise UpdateError('Invalid stable version')
 return tuple(map(int,value.split('.')))
def safe_dir(value):
 p=pathlib.Path(value).absolute()
 if p.parent==p or str(p).startswith(('\\\\','//')):raise UpdateError('Installation must be a local directory')
 for item in (p,*p.parents):
  if item.exists() and (item.is_symlink() or getattr(item.lstat(),'st_file_attributes',0)&0x400):raise UpdateError('Reparse/symlink paths are forbidden')
 return p
def atomic(path,value):
 path=pathlib.Path(path);safe_dir(path.parent)
 temp=path.with_name(path.name+'.'+secrets.token_hex(6)+'.tmp')
 with temp.open('x',encoding='utf-8',newline='\n') as f:json.dump(value,f,indent=2);f.flush();os.fsync(f.fileno())
 os.replace(temp,path)
def strict_json(data):
 def pairs(items):
  result={}
  for k,v in items:
   if k in result:raise UpdateError('Duplicate metadata key')
   result[k]=v
  return result
 return json.loads(data,object_pairs_hook=pairs,parse_constant=lambda _:(_ for _ in ()).throw(UpdateError('Invalid number')))
class NoRedirect(urllib.request.HTTPRedirectHandler):
 def redirect_request(self,*args,**kwargs):return None
def fetch(url,limit,token=None,accept='application/octet-stream'):
 opener=urllib.request.build_opener(NoRedirect())
 for _ in range(6):
  u=urllib.parse.urlsplit(url)
  if u.scheme!='https' or u.username or u.password or u.hostname not in ('api.github.com','github.com','objects.githubusercontent.com','release-assets.githubusercontent.com'):raise UpdateError('Untrusted release URL')
  headers={'User-Agent':'Atomic-Agent-Updater/1','Accept':accept}
  if token and u.hostname=='api.github.com':headers['Authorization']='Bearer '+token
  try:
   with opener.open(urllib.request.Request(url,headers=headers),timeout=30) as reply:
    data=reply.read(limit+1)
    if len(data)>limit:raise UpdateError('Release download exceeds limit')
    return data
  except urllib.error.HTTPError as error:
   if error.code in (301,302,303,307,308):url=urllib.parse.urljoin(url,error.headers.get('Location',''));continue
   raise UpdateError('GitHub release request failed (HTTP '+str(error.code)+')') from None
  except (OSError,ValueError):raise UpdateError('Release connection failed') from None
 raise UpdateError('Too many release redirects')
def verify_signature(data,signature,key=ROOT/'updates/trusted-key.xml'):
 if os.name!='nt':raise UpdateError('Production signature verification currently requires Windows')
 if not 128<=len(signature)<=1024:raise UpdateError('Invalid signature size')
 with tempfile.TemporaryDirectory(prefix='atomic-verify-') as name:
  folder=pathlib.Path(name);(folder/'manifest').write_bytes(data);(folder/'signature').write_bytes(signature)
  verifier=ROOT/'updates/AtomicVerify.exe'
  if not verifier.is_file():raise UpdateError('Native signature verifier is missing')
  r=subprocess.run([str(verifier),str(key),str(folder/'manifest'),str(folder/'signature')],capture_output=True,timeout=30,creationflags=getattr(subprocess,'CREATE_NO_WINDOW',0))
  if r.returncode:raise UpdateError('Publisher signature is invalid')
def current(root):
 d=strict_json((root/'current.json').read_bytes());v=d.get('version');version(v)
 if d.get('path')!='versions/'+v:raise UpdateError('Invalid current release pointer')
 app=safe_dir(root/d['path'])
 if not app.is_dir():raise UpdateError('Installed release is missing')
 return v,app
def release_info(token=None,transport=fetch):
 d=strict_json(transport('https://api.github.com/repos/'+REPOSITORY+'/releases/latest',1024*1024,token,'application/vnd.github+json'))
 if d.get('draft') or d.get('prerelease'):raise UpdateError('Only stable published releases are accepted')
 tag=d.get('tag_name','');v=tag.removeprefix('v');version(v)
 if tag!='v'+v:raise UpdateError('Unexpected release tag')
 assets={a.get('name'):a for a in d.get('assets',[]) if isinstance(a,dict)}
 prefix='AtomicAgent-'+v+'-windows-x64'
 def asset(name,limit):
  a=assets.get(name)
  if not a or not isinstance(a.get('size'),int) or not 0<a['size']<=limit:raise UpdateError('Missing or oversized release asset')
  url=a.get('url','')
  if not re.fullmatch(r'https://api\.github\.com/repos/'+re.escape(REPOSITORY)+r'/releases/assets/[0-9]+',url):raise UpdateError('Unexpected asset URL')
  return transport(url,limit,token)
 raw=asset(prefix+'.manifest.json',65536);sig=asset(prefix+'.manifest.sig',2048)
 return v,prefix,raw,sig,lambda:asset(prefix+'.zip',MAX_ARCHIVE)
def trusted_manifest(v,prefix,raw,signature,verifier=verify_signature):
 verifier(raw,signature);m=strict_json(raw)
 if m.get('format')!=1 or m.get('repository')!=REPOSITORY or m.get('version')!=v or m.get('platform')!='windows-x64':raise UpdateError('Manifest identity mismatch')
 a=m.get('archive',{})
 if a.get('name')!=prefix+'.zip' or not re.fullmatch('[a-f0-9]{64}',a.get('sha256','')) or type(a.get('bytes')) is not int or not 0<a['bytes']<=MAX_ARCHIVE:raise UpdateError('Invalid archive metadata')
 return m
def extract_verified(data,manifest,target):
 a=manifest['archive']
 if len(data)!=a['bytes'] or hashlib.sha256(data).hexdigest()!=a['sha256']:raise UpdateError('Release archive integrity check failed')
 import io
 with zipfile.ZipFile(io.BytesIO(data)) as archive:
  infos=archive.infolist();names=set();total=0
  if len(infos)>5000:raise UpdateError('Too many package entries')
  for info in infos:
   path=pathlib.PurePosixPath(info.filename);parts=path.parts
   if not parts or path.is_absolute() or info.orig_filename!=info.filename or any(p in ('.','..') or re.search(r'[:<>"|?*]',p) or p.endswith((' ','.')) or re.match(r'^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$)',p,re.I) for p in parts) or '\\' in info.filename or any(ord(c)<32 for c in info.filename):raise UpdateError('Unsafe package path')
   if parts[0] in ('data','projects','state','settings.json','current.json','.git') or any(p in ('browser.env','provider-key.txt') for p in parts):raise UpdateError('User data cannot be part of an update')
   mode=info.external_attr>>16
   if stat.S_ISLNK(mode) or mode&0o170000 not in (0,stat.S_IFREG,stat.S_IFDIR):raise UpdateError('Package link/device forbidden')
   folded=info.filename.rstrip('/').casefold()
   if folded in names:raise UpdateError('Duplicate/case-colliding package entry')
   names.add(folded);total+=info.file_size
   if info.flag_bits&1 or info.file_size>MAX_ARCHIVE or total>MAX_UNPACKED:raise UpdateError('Invalid package size/encryption')
  if not {'version','deploy.py','deployment.py','updater.py','manifest.json','updates/trusted-key.xml'}.issubset(names):raise UpdateError('Incomplete application package')
  target.mkdir(parents=True,exist_ok=False)
  for info in infos:
   path=target.joinpath(*pathlib.PurePosixPath(info.filename).parts)
   if info.is_dir():path.mkdir(parents=True,exist_ok=True);continue
   path.parent.mkdir(parents=True,exist_ok=True)
   with path.open('xb') as f:f.write(archive.read(info))
 if (target/'VERSION').read_text().strip()!=manifest['version']:raise UpdateError('Package version mismatch')
 return target
@contextlib.contextmanager
def update_lock(root):
 p=root/'.update.lock';fd=None
 try:
  fd=os.open(p,os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600);os.write(fd,str(os.getpid()).encode());yield
 except FileExistsError:raise UpdateError('Another updater is running; retry later') from None
 finally:
  if fd is not None:os.close(fd);p.unlink(missing_ok=True)
def maintenance(data,action,lease=None):
 cfg=strict_json((data/'settings.json').read_bytes());port=cfg['uiPort']
 if type(port) is not int or not 1<=port<=65535:raise UpdateError('Invalid local control port')
 base='http://127.0.0.1:'+str(port);opener=urllib.request.build_opener(NoRedirect())
 try:
  with opener.open(base+'/workspace/session',timeout=5) as r:token=json.load(r)['token']
  obj={'action':action}
  if lease:obj['lease']=lease
  request=urllib.request.Request(base+'/workspace/update-lock',json.dumps(obj).encode(),{'Content-Type':'application/json','X-Workspace-Token':token})
  with opener.open(request,timeout=15) as r:return json.load(r)
 except (OSError,ValueError,KeyError):raise UpdateError('Application is busy or idle status cannot be verified; update postponed') from None
def hooks(app):
 spec=importlib.util.spec_from_file_location('atomic_installed_deployment',app/'deployment.py');module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module);return module
def state(data):
 try:return strict_json((data/'update-state.json').read_bytes())
 except FileNotFoundError:return {}
def verify_installed(app,expected_hash=None):
 app=safe_dir(app);raw=(app/'manifest.json').read_bytes();digest=hashlib.sha256(raw).hexdigest()
 if len(raw)>2*1024*1024 or expected_hash and digest!=expected_hash:raise UpdateError('Installed release manifest changed')
 m=strict_json(raw)
 for item in m['files']:
  name=item['path'];parts=pathlib.PurePosixPath(name).parts
  if not parts or name.startswith('/') or '..' in parts or '\\' in name or ':' in name:raise UpdateError('Unsafe installed manifest path')
  p=app.joinpath(*parts);safe_dir(p.parent);s=p.lstat()
  if not stat.S_ISREG(s.st_mode) or p.is_symlink() or getattr(s,'st_file_attributes',0)&0x400 or s.st_nlink!=1:raise UpdateError('Installed release contains an unsafe file')
  if s.st_size!=item['bytes'] or hashlib.sha256(p.read_bytes()).hexdigest()!=item['sha256']:raise UpdateError('Installed release integrity check failed')
 return digest
def acknowledge(data,lease):
 folder=safe_dir(data/'update-control');folder.mkdir(exist_ok=True)
 digest=hashlib.sha256(lease.encode()).hexdigest();atomic(folder/(digest+'.json'),{'released':digest})
def apply_candidate(root,data,old_v,old_app,new_v,candidate,h,gate=maintenance):
 # Build candidate while old application remains available, then acquire its idle lease.
 old_hash=verify_installed(old_app,state(data).get('trustedManifestHashes',{}).get(old_v));new_hash=verify_installed(candidate)
 h.build_existing(data,candidate);lease=gate(data,'begin')['lease'];stopped=False;committed=False
 try:
  if candidate.parent!=root/'versions':
   final=root/'versions'/new_v
   if final.exists():raise UpdateError('Candidate release already exists')
   os.replace(candidate,final);candidate=final
  # Our acquired lease already proves idle and blocks new work. A generic idle
  # query intentionally reports maintenance as non-idle, so do not re-acquire it.
  try:
   stopped=True;h.lifecycle(root,'stop',data_dir=data,app_root=old_app)
   boot=secrets.token_urlsafe(32);result=h.start_existing(data,candidate,timeout=180,startup_lease=boot)
   if not result.get('ready'):raise UpdateError('Candidate readiness failed')
   atomic(root/'current.json',{'version':new_v,'path':'versions/'+new_v})
   s=state(data);hashes=s.get('trustedManifestHashes',{});hashes.update({old_v:old_hash,new_v:new_hash})
   s.update({'previousVersion':old_v,'highestVersion':max([old_v,new_v,s.get('highestVersion','0.0.0')],key=version),'updatedAt':int(time.time()),'trustedManifestHashes':hashes});atomic(data/'update-state.json',s)
   acknowledge(data,boot);committed=True
  except Exception:
   atomic(root/'current.json',{'version':old_v,'path':'versions/'+old_v})
   try:h.lifecycle(root,'stop',data_dir=data,app_root=candidate)
   except Exception:pass
   restore=secrets.token_urlsafe(32)
   try:
    h.start_existing(data,old_app,timeout=180,startup_lease=restore);acknowledge(data,restore);gate(data,'end',restore)
   except Exception:raise UpdateError('Update failed; previous version retained but service recovery requires restarting the launcher') from None
   raise UpdateError('Update health check failed; previous release restored') from None
  # Never stop an activated candidate after attempting to unlock: the response may
  # be lost after the server already accepted user work. A restart honours the ACK.
  try:gate(data,'end',boot)
  except Exception:return {'status':'updated','version':new_v,'previousVersion':old_v,'restartNeeded':True,'userDataPreserved':True}
  return {'status':'updated','version':new_v,'previousVersion':old_v,'userDataPreserved':True}
 finally:
  if not stopped:
   try:gate(data,'end',lease)
   except UpdateError:pass
def run(action,install_root,data_dir,transport=fetch,verifier=verify_signature):
 root=safe_dir(install_root);data=safe_dir(data_dir);old_v,old_app=current(root)
 if data==root/'versions' or root/'versions' in data.parents:raise UpdateError('User data must be outside versioned application files')
 cfg=strict_json((data/'settings.json').read_bytes())
 verify_installed(old_app,state(data).get('trustedManifestHashes',{}).get(old_v))
 if action=='rollback':
  with update_lock(root):
   prior=state(data).get('previousVersion');version(prior);target=safe_dir(root/'versions'/prior)
   if not target.is_dir():raise UpdateError('Previous release is unavailable')
   expected=state(data).get('trustedManifestHashes',{}).get(prior)
   if not expected:raise UpdateError('Previous release has no recorded integrity baseline')
   verify_installed(target,expected)
   return apply_candidate(root,data,old_v,old_app,prior,target,hooks(old_app))
 if action=='apply' and cfg.get('autoUpdates',True) is False:return {'status':'disabled','version':old_v}
 token=os.environ.get('ATOMIC_GITHUB_TOKEN')
 v,prefix,raw,sig,download=release_info(token,transport);m=trusted_manifest(v,prefix,raw,sig,verifier)
 high=state(data).get('highestVersion',old_v)
 if version(v)<=max(version(old_v),version(high)):return {'status':'current','version':old_v,'latest':v}
 if action=='check':return {'status':'available','update_available':True,'version':old_v,'latest':v,'signatureVerified':True}
 with update_lock(root):
  if (root/'versions'/v).exists():raise UpdateError('Candidate directory already exists; inspect the previous failed update')
  # A busy app leaves no half-installed version: staging is temporary and never contains user data.
  with tempfile.TemporaryDirectory(prefix='.update-stage-',dir=root) as staging:
   assert pathlib.Path(staging).resolve().parent==root.resolve()
   candidate=extract_verified(download(),m,pathlib.Path(staging)/'app')
   if (candidate/'updates/trusted-key.xml').read_bytes()!=(old_app/'updates/trusted-key.xml').read_bytes():raise UpdateError('Unannounced signing key change rejected')
   spec=importlib.util.spec_from_file_location('atomic_candidate_deploy',candidate/'deploy.py');d=importlib.util.module_from_spec(spec);spec.loader.exec_module(d);d.verify_manifest()
   return apply_candidate(root,data,old_v,old_app,v,candidate,hooks(old_app))
def main():
 p=argparse.ArgumentParser();p.add_argument('--install-root',required=True);p.add_argument('--data-dir',required=True);p.add_argument('action',choices=['check','apply','rollback']);a=p.parse_args()
 try:result=run(a.action,a.install_root,a.data_dir);print(json.dumps(result));return 0
 except Exception as e:
  # No raw network exceptions, headers, provider settings, keys or tokens in output.
  message=str(e) if isinstance(e,UpdateError) else 'Update operation failed; current release and user data were retained'
  print(json.dumps({'status':'postponed' if 'postponed' in message or 'busy' in message else 'error','message':message[:240]}));return 1
if __name__=='__main__':raise SystemExit(main())
