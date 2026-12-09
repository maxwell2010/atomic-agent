"""Fail-closed release/source secret checks. Findings contain paths/rule names only."""
import argparse,json,pathlib,re,subprocess,sys,zipfile
RULES={
 'private-key':re.compile(rb'-----BEGIN (?:RSA |EC |OPENSSH |ENCRYPTED )?PRIVATE KEY-----'),
 'private-rsa-xml':re.compile(rb'<RSAKeyValue>[\s\S]{0,15000}<(?:D|P|Q)>'),
 'github-token':re.compile(rb'gh[opsur]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,}'),
 'cloud-access-key':re.compile(rb'\b(?:AKIA|ASIA)[A-Z0-9]{16}\b'),
 'literal-secret':re.compile(rb'''(?im)^\s*(?:["']?)(?:api[_-]?key|access[_-]?token|password|browser_proxy_token|atomic_release_signing_key)(?:["']?)\s*[:=]\s*["']([A-Za-z0-9_+/=-]{24,})["']\s*[,;]?\s*$'''),
}
DENIED_PARTS={'.env','browser.env','settings.json','compose.json','launcher.json','update-state.json','current.json','.atomic-trash'}
DENIED_SUFFIXES={'.gguf','.safetensors','.log','.sqlite','.db','.key','.pfx','.p12'}
def inspect(name,data):
 p=pathlib.PurePosixPath(name.replace('\\','/'))
 findings=[]
 if any(x in DENIED_PARTS for x in p.parts) or p.suffix.lower() in DENIED_SUFFIXES:findings.append({'path':name,'rule':'runtime-or-private-artifact'})
 if len(data)>32*1024*1024:return findings
 for rule,pattern in RULES.items():
  if pattern.search(data):findings.append({'path':name,'rule':rule})
 return findings
def scan_tree(root,tracked=False):
 root=pathlib.Path(root).resolve();findings=[]
 if tracked:
  names=subprocess.check_output(['git','-C',str(root),'ls-files','-z']).decode().split('\0');paths=[root/n for n in names if n]
 else:paths=[p for p in root.rglob('*') if p.is_file() and '.git' not in p.relative_to(root).parts and '__pycache__' not in p.parts]
 for p in paths:
  if p.is_symlink():findings.append({'path':str(p.relative_to(root)),'rule':'symlink'});continue
  findings.extend(inspect(p.relative_to(root).as_posix(),p.read_bytes()))
 return findings
def scan_archive(path):
 findings=[]
 with zipfile.ZipFile(path) as archive:
  for info in archive.infolist():
   if not info.is_dir():findings.extend(inspect(info.filename,archive.read(info)))
 return findings
def main():
 p=argparse.ArgumentParser();p.add_argument('path');p.add_argument('--tracked',action='store_true');a=p.parse_args()
 findings=scan_archive(a.path) if pathlib.Path(a.path).suffix=='.zip' else scan_tree(a.path,a.tracked)
 print(json.dumps({'passed':not findings,'findings':findings},ensure_ascii=False));return bool(findings)
if __name__=='__main__':raise SystemExit(main())
