import hashlib,io,json,os,pathlib,subprocess,tempfile,types,unittest,zipfile
from unittest.mock import patch
import updater as u
class UpdateTests(unittest.TestCase):
 def setUp(self):self.tmp=tempfile.TemporaryDirectory(prefix='atomic-update-test-');self.root=pathlib.Path(self.tmp.name)
 def tearDown(self):self.tmp.cleanup()
 def installed(self,folder,v):
  folder.mkdir(parents=True,exist_ok=True);data=v.encode();(folder/'VERSION').write_bytes(data)
  (folder/'manifest.json').write_text(json.dumps({'files':[{'path':'VERSION','bytes':len(data),'sha256':hashlib.sha256(data).hexdigest()}]}))
  return folder
 def manifest(self,data,v='0.2.0'):
  return {'format':1,'repository':u.REPOSITORY,'version':v,'platform':'windows-x64','archive':{'name':'AtomicAgent-'+v+'-windows-x64.zip','sha256':hashlib.sha256(data).hexdigest(),'bytes':len(data)}}
 def package(self,extra=()):
  b=io.BytesIO()
  with zipfile.ZipFile(b,'w') as z:
   for n in ('VERSION','deploy.py','deployment.py','updater.py','manifest.json','updates/trusted-key.xml'):z.writestr(n,'0.2.0' if n=='VERSION' else 'fixture')
   for n,value in extra:z.writestr(n,value)
  return b.getvalue()
 def test_signature_identity_and_metadata(self):
  m=self.manifest(b'abc');raw=json.dumps(m).encode();verified=[]
  self.assertEqual(u.trusted_manifest('0.2.0','AtomicAgent-0.2.0-windows-x64',raw,b'sig',lambda a,b:verified.append(a)),m);self.assertEqual(verified,[raw])
  m['repository']='other/repo'
  with self.assertRaises(u.UpdateError):u.trusted_manifest('0.2.0','AtomicAgent-0.2.0-windows-x64',json.dumps(m).encode(),b's',lambda *_:None)
  for v in ('v1.0.0','1.0','01.0.0','1.0.0-beta','../../bad'):
   with self.assertRaises(u.UpdateError):u.version(v)
  with self.assertRaises(u.UpdateError):u.strict_json(b'{"a":1,"a":2}')
 def test_archive_integrity_and_paths(self):
  data=self.package();u.extract_verified(data,self.manifest(data),self.root/'good')
  with self.assertRaises(u.UpdateError):u.extract_verified(data+b'x',self.manifest(data),self.root/'bad')
  for i,name in enumerate(('../escape','a/../../escape','/absolute','C:'+chr(92)+'escape','folder/name:stream','CON','settings.json','data/private','src/A','src/a')):
   extras=[(name,'bad')]
   if name=='src/a':extras=[('src/A','one'),('src/a','two')]
   b=self.package(extras)
   if name=='src/A':continue
   with self.subTest(name=name),self.assertRaises(u.UpdateError):u.extract_verified(b,self.manifest(b),self.root/('bad'+str(i)))
 def test_symlink_entry_rejected(self):
  b=io.BytesIO()
  with zipfile.ZipFile(b,'w') as z:
   x=zipfile.ZipInfo('link');x.create_system=3;x.external_attr=(0o120777<<16);z.writestr(x,'/outside')
  with self.assertRaises(u.UpdateError):u.extract_verified(b.getvalue(),self.manifest(b.getvalue()),self.root/'link')
 def test_download_redirect_does_not_forward_token(self):
  requests=[]
  class Response:
   def __enter__(self):return self
   def __exit__(self,*_):pass
   def read(self,_):return b'ok'
  class Opener:
   def open(self,request,timeout):
    requests.append(request)
    if len(requests)==1:raise u.urllib.error.HTTPError(request.full_url,302,'redirect',{'Location':'https://release-assets.githubusercontent.com/asset'},None)
    return Response()
  with patch.object(u.urllib.request,'build_opener',return_value=Opener()):self.assertEqual(u.fetch('https://api.github.com/asset',10,'fixture-not-a-real-token'),b'ok')
  self.assertTrue(requests[0].has_header('Authorization'));self.assertFalse(requests[1].has_header('Authorization'))
  with self.assertRaises(u.UpdateError):u.fetch('http://github.com/x',10)
  with self.assertRaises(u.UpdateError):u.fetch('https://evil.example/x',10)
 def test_concurrent_updater_lock(self):
  with u.update_lock(self.root):
   with self.assertRaises(u.UpdateError):
    with u.update_lock(self.root):pass
  self.assertFalse((self.root/'.update.lock').exists())
 def test_candidate_failure_restores_old_pointer_and_userdata(self):
  old=self.installed(self.root/'versions/0.1.0','0.1.0');new=self.installed(self.root/'versions/0.2.0','0.2.0');data=self.root/'data';data.mkdir();(data/'private-project.txt').write_text('keep')
  u.atomic(self.root/'current.json',{'version':'0.1.0','path':'versions/0.1.0'});events=[]
  def start(d,app,timeout,startup_lease=None):
   events.append(app.name)
   if app==new:raise ValueError('fixture health failure')
   return {'ready':True}
  h=types.SimpleNamespace(build_existing=lambda *_:None,stop_existing=lambda *_:None,start_existing=start,lifecycle=lambda *_a,**_k:None)
  with self.assertRaises(u.UpdateError):u.apply_candidate(self.root,data,'0.1.0',old,'0.2.0',new,h,lambda *_:{'lease':'fixture'})
  self.assertEqual(events,['0.2.0','0.1.0']);self.assertEqual(u.current(self.root)[0],'0.1.0');self.assertEqual((data/'private-project.txt').read_text(),'keep')
 def test_busy_candidate_does_not_activate(self):
  old=self.installed(self.root/'versions/0.1.0','0.1.0');new=self.installed(self.root/'staging/app','0.2.0');data=self.root/'data';data.mkdir();u.atomic(self.root/'current.json',{'version':'0.1.0','path':'versions/0.1.0'})
  def gate(*_):raise u.UpdateError('busy; update postponed')
  with self.assertRaises(u.UpdateError):u.apply_candidate(self.root,data,'0.1.0',old,'0.2.0',new,types.SimpleNamespace(build_existing=lambda *_:None),gate)
  self.assertEqual(u.current(self.root)[0],'0.1.0');self.assertFalse((self.root/'versions/0.2.0').exists())
 def test_existing_release_tamper(self):
  app=self.installed(self.root/'app','0.1.0');digest=u.verify_installed(app);(app/'VERSION').write_text('tamper')
  with self.assertRaises(u.UpdateError):u.verify_installed(app,digest)
 def test_unlock_response_loss_never_stops_activated_work(self):
  old=self.installed(self.root/'versions/0.1.0','0.1.0');new=self.installed(self.root/'versions/0.2.0','0.2.0');data=self.root/'data';data.mkdir();u.atomic(self.root/'current.json',{'version':'0.1.0','path':'versions/0.1.0'});stops=[]
  def gate(_d,action,*_):
   if action=='begin':return {'lease':'fixture'}
   raise OSError('fixture response loss')
  h=types.SimpleNamespace(build_existing=lambda *_:None,lifecycle=lambda *_a,**k:stops.append(k['app_root']),start_existing=lambda *_a,**_k:{'ready':True})
  result=u.apply_candidate(self.root,data,'0.1.0',old,'0.2.0',new,h,gate)
  self.assertEqual(result['status'],'updated');self.assertTrue(result['restartNeeded']);self.assertEqual(u.current(self.root)[0],'0.2.0');self.assertEqual(stops,[old]);self.assertEqual(len(list((data/'update-control').glob('*.json'))),1)
 @unittest.skipUnless(os.name=='nt','Windows platform signature verifier')
 def test_real_rsa_signature_and_tamper(self):
  key=self.root/'private.xml';pub=self.root/'public.xml';msg=self.root/'message';sig=self.root/'signature';msg.write_bytes(b'update fixture')
  exe=str(pathlib.Path(os.environ['SystemRoot'])/'System32/WindowsPowerShell/v1.0/powershell.exe');script=str(u.ROOT/'updates/crypto.ps1')
  def call(*args):subprocess.run([exe,'-NoProfile','-NonInteractive','-File',script,*args],check=True,capture_output=True,timeout=30)
  call('-Mode','generate','-KeyFile',str(key),'-PublicOut',str(pub));call('-Mode','sign','-KeyFile',str(key),'-InputFile',str(msg),'-SignatureFile',str(sig))
  u.verify_signature(msg.read_bytes(),sig.read_bytes(),pub)
  with self.assertRaises(u.UpdateError):u.verify_signature(b'tampered',sig.read_bytes(),pub)
if __name__=='__main__':unittest.main()
