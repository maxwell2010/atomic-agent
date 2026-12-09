"""Finite filesystem tools. No shell, subprocess, package install or network client."""
import difflib
import base64
import hashlib
import http.server
import json
import os
import re
import secrets
import stat
import threading
import time

ROOT = os.environ.get('WORKSPACE_ROOT', '/workspace')
LIMIT = 256 * 1024
LOCK = threading.RLock()
PENDING = {}
FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW

def parts(path, root_ok=False):
    if not isinstance(path, str) or len(path) > 1024: raise ValueError('Invalid path')
    if root_ok and path in ('', '.'): return []
    if not path or path.startswith('/') or '\\' in path or ':' in path: raise ValueError('Relative paths only')
    seq=path.split('/')
    for s in seq:
        if s in ('', '.', '..') or s[-1:] in (' ', '.') or any(ord(c)<32 for c in s): raise ValueError('Unsafe path component')
        if re.search(r'[<>"|?*]',s) or re.match(r'^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$)',s,re.I): raise ValueError('Reserved filename')
        if s.casefold() == '.atomic-trash': raise ValueError('Recovery storage is protected')
    return seq

def parent(path):
    seq=parts(path)
    fd=os.open(ROOT,FLAGS)
    try:
        for component in seq[:-1]:
            nextfd=os.open(component,FLAGS,dir_fd=fd);os.close(fd);fd=nextfd
        return fd,seq[-1]
    except BaseException:
        os.close(fd);raise

def snapshot(fd,name):
    try: st=os.stat(name,dir_fd=fd,follow_symlinks=False)
    except FileNotFoundError: return {'kind':'missing'}
    if stat.S_ISLNK(st.st_mode): raise ValueError('Links are not allowed')
    if stat.S_ISDIR(st.st_mode): return {'kind':'directory','inode':st.st_ino,'device':st.st_dev}
    if not stat.S_ISREG(st.st_mode) or st.st_nlink!=1: raise ValueError('Only regular, non-hardlinked files are allowed')
    if st.st_size>LIMIT: raise ValueError('File exceeds 256 KiB tool limit')
    f=os.open(name,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK,dir_fd=fd)
    try:
        now=os.fstat(f)
        if not stat.S_ISREG(now.st_mode) or now.st_nlink!=1: raise ValueError('Unsafe file')
        data=os.read(f,LIMIT+1)
        if len(data)>LIMIT: raise ValueError('File exceeds limit')
        text=data.decode('utf-8-sig')
        if '\x00' in text: raise ValueError('Binary files are not supported')
        return {'kind':'file','sha256':hashlib.sha256(data).hexdigest(),'content':text,'original_b64':base64.b64encode(data).decode()}
    finally: os.close(f)

def list_dir(path='.'):
    seq=parts(path,True); fd=os.open(ROOT,FLAGS)
    try:
        for s in seq:
            n=os.open(s,FLAGS,dir_fd=fd);os.close(fd);fd=n
        result=[]
        for name in sorted(os.listdir(fd)):
            if name.casefold()=='.atomic-trash': continue
            s=os.stat(name,dir_fd=fd,follow_symlinks=False)
            kind='directory' if stat.S_ISDIR(s.st_mode) else 'file'
            if stat.S_ISLNK(s.st_mode) or (stat.S_ISREG(s.st_mode) and s.st_nlink!=1): kind='blocked-link'
            result.append({'name':name,'kind':kind,'bytes':s.st_size})
            if len(result)>=300: break
        return {'path':path,'entries':result,'limit':300}
    finally: os.close(fd)

def execute(op):
    action=op.get('action');path=op.get('path','.')
    if action=='list': return list_dir(path)
    if action=='read':
        fd,name=parent(path)
        try:
            s=snapshot(fd,name)
            if s['kind']!='file': raise ValueError('Not a text file')
            return {k:v for k,v in s.items() if k!='original_b64'}
        finally: os.close(fd)
    if action not in ('write','mkdir','delete'): raise ValueError('Unsupported action')
    fd,name=parent(path)
    try:
        old=snapshot(fd,name)
        content=op.get('content','')
        if action=='write':
            if not isinstance(content,str) or len(content.encode('utf-8'))>LIMIT or '\x00' in content: raise ValueError('Invalid UTF-8 text or file too large')
            if old['kind'] not in ('file','missing'): raise ValueError('Cannot overwrite a directory')
            diff=''.join(line if line.endswith('\n') else line+'\n\\ No newline at end of file\n' for line in difflib.unified_diff(old.get('content','').splitlines(True),content.splitlines(True),fromfile=path,tofile=path))
        else:
            if action=='mkdir' and old['kind']!='missing': raise ValueError('Path already exists')
            if action=='delete' and old['kind']=='missing': raise ValueError('Path does not exist')
            diff=('CREATE DIRECTORY ' if action=='mkdir' else 'MOVE TO RECOVERY STORAGE ')+path
            if action=='delete' and old['kind']=='directory':
                # Deleting a project directory must be explicit, bounded and link-free.
                tree=check_tree(fd,name)
                old['tree']=tree
                diff+='\n'+'\n'.join('  '*row[0]+row[1] for row in tree)
        now=time.monotonic()
        for key in list(PENDING):
            if PENDING[key]['expires']<now: del PENDING[key]
        if len(PENDING)>=32: raise ValueError('Too many pending changes; apply or discard previous proposals')
        ticket=secrets.token_urlsafe(24)
        PENDING[ticket]={'action':action,'path':path,'content':content,'old':old,'expires':now+1800,'diff':diff}
        return {'pending':ticket,'action':action,'path':path,'diff':diff,'expires_in':1800,'requires_approval':True}
    finally: os.close(fd)

def check_tree(fd,name):
    child=os.open(name,FLAGS,dir_fd=fd)
    count=[0]; entries=[]
    def scan(current,depth):
        if depth>40: raise ValueError('Directory too deep to delete safely')
        for entry in sorted(os.listdir(current)):
            count[0]+=1
            if count[0]>10000: raise ValueError('Directory too large for one delete')
            s=os.stat(entry,dir_fd=current,follow_symlinks=False)
            entries.append([depth,entry,s.st_ino,s.st_size,s.st_mtime_ns,s.st_ctime_ns])
            if stat.S_ISLNK(s.st_mode) or (stat.S_ISREG(s.st_mode) and s.st_nlink!=1): raise ValueError('Directory contains links')
            if stat.S_ISDIR(s.st_mode):
                sub=os.open(entry,FLAGS,dir_fd=current)
                try:scan(sub,depth+1)
                finally:os.close(sub)
            elif not stat.S_ISREG(s.st_mode): raise ValueError('Directory contains special files')
    try:scan(child,0)
    finally:os.close(child)
    return entries

def apply(ticket):
    entry=PENDING.get(ticket)
    if not entry or entry['expires']<time.monotonic(): raise ValueError('Proposal expired; request a new proposal')
    fd,name=parent(entry['path']); root=os.open(ROOT,FLAGS); trash=None
    temp=None
    try:
        present=snapshot(fd,name)
        if entry['old'].get('tree') is not None:present['tree']=check_tree(fd,name)
        if present!=entry['old']: raise ValueError('File changed after preview; request a new proposal')
        try:os.mkdir('.atomic-trash',mode=0o700,dir_fd=root)
        except FileExistsError:pass
        trash=os.open('.atomic-trash',FLAGS,dir_fd=root)
        if entry['action']=='mkdir':os.mkdir(name,mode=0o755,dir_fd=fd)
        elif entry['action']=='delete':
            if entry['old']['kind']=='directory':check_tree(fd,name)
            recovery=secrets.token_hex(16)
            os.rename(name,recovery,src_dir_fd=fd,dst_dir_fd=trash)
            record={'original_path':entry['path'],'stored_as':recovery,'time':time.time()}
            log=os.open(recovery+'.json',os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW,0o600,dir_fd=trash)
            try:os.write(log,json.dumps(record,ensure_ascii=False).encode())
            finally:os.close(log)
        else:
            temp='.atomic-write-'+secrets.token_hex(16)
            out=os.open(temp,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW,0o644,dir_fd=fd)
            try:
                data=entry['content'].encode('utf-8');offset=0
                while offset<len(data):offset+=os.write(out,data[offset:])
                os.fsync(out)
            finally:os.close(out)
            if entry['old']['kind']=='file':
                backup=secrets.token_hex(16)
                b=os.open(backup,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW,0o600,dir_fd=trash)
                try:os.write(b,base64.b64decode(entry['old']['original_b64']))
                finally:os.close(b)
                meta=os.open(backup+'.json',os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW,0o600,dir_fd=trash)
                try:os.write(meta,json.dumps({'original_path':entry['path'],'stored_as':backup,'time':time.time()}).encode())
                finally:os.close(meta)
            os.replace(temp,name,src_dir_fd=fd,dst_dir_fd=fd);temp=None
        del PENDING[ticket]
        return {'applied':True,'action':entry['action'],'path':entry['path'],'recovery':'.atomic-trash'}
    finally:
        if temp:
            try:os.unlink(temp,dir_fd=fd)
            except FileNotFoundError:pass
        if trash is not None:os.close(trash)
        os.close(root);os.close(fd)

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args):pass
    def do_POST(self):
        status=200
        try:
            if self.path!='/rpc':raise ValueError('Unknown endpoint')
            n=int(self.headers.get('Content-Length','0'))
            if not 0<n<1024*1024:raise ValueError('Request too large')
            self.connection.settimeout(15)
            obj=json.loads(self.rfile.read(n))
            if not isinstance(obj,dict):raise ValueError('Object required')
            with LOCK:
                action=obj.get('action')
                if action=='apply':result=apply(obj.get('ticket',''))
                elif action=='discard':PENDING.pop(obj.get('ticket',''),None);result={'discarded':True}
                elif action=='pending':result={'proposals':[dict(ticket=k,action=v['action'],path=v['path'],diff=v['diff']) for k,v in PENDING.items() if v['expires']>time.monotonic()]}
                else:result=execute(obj)
        except (ValueError,OSError,UnicodeError,TypeError) as e:
            status=400;result={'error':str(e)}
        data=json.dumps(result,ensure_ascii=False).encode();self.send_response(status);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)

if __name__=='__main__': http.server.ThreadingHTTPServer(('0.0.0.0',8090),Handler).serve_forever()
