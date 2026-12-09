"""Private browser egress proxy: public pinned DNS destinations, one approved hostname."""
import http.client,http.server,json,os,secrets,select,socket,sys,threading,time
sys.path.insert(0,os.path.dirname(__file__))
from public_page import validate_url,resolve_public
ALLOWED=None
TOKEN=os.environ.get('BROWSER_PROXY_TOKEN','')
LOCK=threading.Lock();SLOTS=threading.BoundedSemaphore(32)
class Admin(http.server.BaseHTTPRequestHandler):
    def log_message(self,*a):pass
    def do_POST(self):
        global ALLOWED
        try:
            if not TOKEN or not secrets.compare_digest(self.headers.get('Authorization',''),'Bearer '+TOKEN):raise ValueError('Unauthorized')
            n=int(self.headers.get('Content-Length','0'))
            if self.path!='/allow' or not 0<n<4096:raise ValueError('Invalid request')
            self.connection.settimeout(5);obj=json.loads(self.rfile.read(n));_,host,_=validate_url(obj['url']);resolve_public(host,443)
            with LOCK:ALLOWED=(host,time.monotonic()+300)
            self.send_response(200);self.end_headers();self.wfile.write(b'{"allowed":true}')
        except Exception:self.send_response(403);self.end_headers()
def destination(url):
    clean,host,port=validate_url(url)
    with LOCK:allowed=ALLOWED
    if not allowed or host!=allowed[0] or time.monotonic()>allowed[1]:raise ValueError('Hostname not approved or session expired')
    return clean,host,port,resolve_public(host,port)
def connect(addr):
    family,kind,proto,_,target=addr;s=socket.socket(family,kind,proto);s.settimeout(8)
    try:s.connect(target);return s
    except Exception:s.close();raise
class Proxy(http.server.BaseHTTPRequestHandler):
    protocol_version='HTTP/1.1'
    def log_message(self,*a):pass
    def reject(self):
        self.send_response(403);self.send_header('Content-Length','0');self.send_header('Connection','close');self.end_headers();self.close_connection=True
    def do_CONNECT(self):
        target=None
        if not SLOTS.acquire(False):self.reject();return
        try:
            _,_,_,addr=destination('https://'+self.path+'/');target=connect(addr)
            self.send_response(200,'Connection established');self.end_headers()
            deadline=time.monotonic()+25;received=0
            while time.monotonic()<deadline and received<8*1024*1024:
                ready,_,_=select.select([self.connection,target],[],[],1)
                for source in ready:
                    data=source.recv(65536)
                    if not data:return
                    received+=len(data);(target if source is self.connection else self.connection).sendall(data)
        except Exception:
            if target is None:
                try:self.reject()
                except OSError:pass
        finally:
            if target:target.close()
            SLOTS.release();self.close_connection=True
    def forward(self):
        target=None
        if not SLOTS.acquire(False):self.reject();return
        try:
            self.connection.settimeout(8)
            clean,host,port,addr=destination(self.path)
            if not clean.startswith('http://') or self.headers.get('Transfer-Encoding'):raise ValueError('Invalid HTTP proxy request')
            n=int(self.headers.get('Content-Length','0'))
            if not 0<=n<=65536:raise ValueError('Request body limit')
            data=self.rfile.read(n)
            if len(data)!=n:raise ValueError('Incomplete body')
            target=connect(addr)
            from urllib.parse import urlsplit,urlunsplit
            p=urlsplit(clean);conn=http.client.HTTPConnection(host,port,timeout=8);conn.sock=target
            skip={'host','connection','proxy-connection','proxy-authorization','transfer-encoding','content-length','upgrade'}
            headers={k:v for k,v in self.headers.items() if k.lower() not in skip};headers['Connection']='close'
            conn.request(self.command,urlunsplit(('','',p.path,p.query,'')),data,headers)
            r=conn.getresponse();body=r.read(2*1024*1024+1)
            if len(body)>2*1024*1024:raise ValueError('Response limit')
            self.send_response(r.status)
            for k,v in r.getheaders():
                if k.lower() not in ('connection','transfer-encoding','content-length','keep-alive'):self.send_header(k,v)
            self.send_header('Content-Length',str(len(body)));self.send_header('Connection','close');self.end_headers();self.wfile.write(body)
        except Exception:
            try:self.reject()
            except OSError:pass
        finally:
            if target:target.close()
            SLOTS.release();self.close_connection=True
    do_GET=do_HEAD=do_POST=do_PUT=do_PATCH=do_DELETE=do_OPTIONS=forward
if __name__=='__main__':
    if len(TOKEN)<32:raise SystemExit('BROWSER_PROXY_TOKEN required')
    threading.Thread(target=http.server.ThreadingHTTPServer(('0.0.0.0',3129),Admin).serve_forever,daemon=True).start()
    http.server.ThreadingHTTPServer(('0.0.0.0',3128),Proxy).serve_forever()
