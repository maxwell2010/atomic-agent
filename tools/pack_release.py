"""Build a Windows x64 release from the source allowlist and an official pinned Python runtime."""
import argparse,hashlib,importlib.util,json,pathlib,subprocess,tempfile,urllib.request,zipfile,io
HERE=pathlib.Path(__file__).resolve().parent;ROOT=HERE.parent
PYTHON_URL='https://www.python.org/ftp/python/3.14.11/python-3.14.11-embed-amd64.zip'
PYTHON_SHA256='52b9775fe08eb7344068fb2ea161482cd78fdccbbe921603271cd60aaaec5964'
def sha(data):return hashlib.sha256(data).hexdigest()
def normalized_files(folder):
 return {p.relative_to(folder).as_posix():p.read_bytes() for p in folder.rglob('*') if p.is_file()}
def manifest(payload):return {'format':1,'kind':'windows-x64 application release','files':[{'path':n,'sha256':sha(d),'bytes':len(d)} for n,d in sorted(payload.items())]}
def pack(out,runtime_archive=None):
 import sys
 sys.path.insert(0,str(ROOT));import updater
 v=(ROOT/'VERSION').read_text().strip();updater.version(v);out=pathlib.Path(out);out.mkdir(parents=True,exist_ok=True)
 spec=importlib.util.spec_from_file_location('atomic_source_builder',HERE/'build_bundle.py');b=importlib.util.module_from_spec(spec);spec.loader.exec_module(b)
 with tempfile.TemporaryDirectory(prefix='atomic-release-') as name:
  folder=pathlib.Path(name)/'source';b.build(ROOT/'src',folder);payload=normalized_files(folder);payload.pop('manifest.json')
 if runtime_archive:data=pathlib.Path(runtime_archive).read_bytes()
 else:
  with urllib.request.urlopen(PYTHON_URL,timeout=60) as r:data=r.read(32*1024*1024+1)
 if len(data)>32*1024*1024 or sha(data)!=PYTHON_SHA256:raise ValueError('Official Python runtime integrity check failed')
 with zipfile.ZipFile(io.BytesIO(data)) as archive:
  for info in archive.infolist():
   if info.is_dir():continue
   p=pathlib.PurePosixPath(info.filename)
   if p.is_absolute() or '..' in p.parts or '\\' in info.filename:raise ValueError('Invalid runtime archive path')
   payload['runtime/'+info.filename]=archive.read(info)
 # Embeddable Python isolation: explicitly add only the adjacent release application root.
 for name in list(payload):
  if name.startswith('runtime/') and name.endswith('._pth'):payload[name]=payload[name].replace(b'#import site',b'#import site')+b'\n..\n'
 # The native GUI is an explicit release-only binary; source exports still reject .exe.
 native=ROOT/'Candy.exe'
 if not native.is_file() or native.is_symlink():raise ValueError('Build native Candy.exe before packaging')
 native_bytes=native.read_bytes()
 payload['Candy.exe']=native_bytes
 payload['Atomic Agent.exe']=native_bytes
 spec=importlib.util.spec_from_file_location('atomic_verifier_builder',HERE/'build_verifier.py');helper=importlib.util.module_from_spec(spec);spec.loader.exec_module(helper)
 payload['updates/AtomicVerify.exe']=helper.build().read_bytes()
 payload['runtime-provenance.json']=json.dumps({'python':{'url':PYTHON_URL,'sha256':PYTHON_SHA256,'version':'3.14.11','platform':'windows-x64'},'modelWeightsIncluded':False,'containerImagesIncluded':False},indent=2).encode()
 # Text source scan plus archive scan below: generated source secrets block publishing.
 spec=importlib.util.spec_from_file_location('atomic_secret_check',HERE/'secret_check.py');s=importlib.util.module_from_spec(spec);spec.loader.exec_module(s)
 findings=[f for n,d in payload.items() for f in s.inspect(n,d)]
 if findings:raise ValueError('Release secret check failed: '+json.dumps(findings))
 payload['manifest.json']=json.dumps(manifest(payload),indent=2).encode()
 prefix='AtomicAgent-'+v+'-windows-x64';archive_path=out/(prefix+'.zip')
 with zipfile.ZipFile(archive_path,'w',zipfile.ZIP_DEFLATED,compresslevel=9) as archive:
  for name,data in sorted(payload.items()):
   info=zipfile.ZipInfo(name,(2026,1,1,0,0,0));info.compress_type=zipfile.ZIP_DEFLATED;info.external_attr=0o100644<<16;archive.writestr(info,data)
 raw=archive_path.read_bytes();m={'format':1,'repository':'maxwell2010/atomic-agent','version':v,'platform':'windows-x64','archive':{'name':archive_path.name,'sha256':sha(raw),'bytes':len(raw)}}
 p=out/(prefix+'.manifest.json');p.write_bytes(json.dumps(m,sort_keys=True,separators=(',',':')).encode())
 (out/'SHA256SUMS.txt').write_text(sha(raw)+'  '+archive_path.name+'\n',encoding='utf-8')
 return {'archive':str(archive_path),'manifest':str(p),'version':v,'bytes':len(raw),'sha256':sha(raw),'files':len(payload)}
if __name__=='__main__':
 p=argparse.ArgumentParser();p.add_argument('--out',required=True);p.add_argument('--runtime-archive');a=p.parse_args();print(json.dumps(pack(a.out,a.runtime_archive),indent=2))
