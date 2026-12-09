"""Fixed-upstream local API bridge with strict Qwen4 input checks. No execution."""
import http.client
import http.server
import json
import os
import re
import urllib.parse
import pathlib
import sys
import secrets
# -I excludes the script directory; explicitly allow only this immutable image directory.
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from security_guard import GuardError, MAX_BYTES, validate_headers, validate_json
from public_page import inspect as inspect_public_page

from runtime_config import load_config
RUNTIME_CONFIG = load_config()
UPSTREAM = RUNTIME_CONFIG['upstreamHost']
UPSTREAM_PORT = RUNTIME_CONFIG['upstreamPort']
ALLOWED_GET = {'/health', '/v1/models', '/props'}
ALLOWED_POST = {'/v1/chat/completions', '/v1/messages', '/v1/responses'}
ALLOWED_HOSTS = {'127.0.0.1:8088', 'localhost:8088', '127.0.0.1:8080', 'localhost:8080', 'atomic-agent-api:8080'}
WORKSPACE_TOKEN = secrets.token_urlsafe(32)

class Proxy(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.0'

    def workspace(self, path):
        if self.headers.get('Sec-Fetch-Site') not in (None, 'same-origin', 'none'):
            self.reject(403,'Same-origin workspace requests only'); return
        origin=self.headers.get('Origin')
        if origin and origin not in ('http://127.0.0.1:8088','http://localhost:8088'):
            self.reject(403,'Workspace origin is not allowed'); return
        if self.command=='GET' and path=='/workspace/session':
            data=json.dumps({'token':WORKSPACE_TOKEN,'root':RUNTIME_CONFIG['public']['workspaceRoot']}).encode()
        elif self.command=='POST' and path in ('/workspace/tool','/workspace/apply','/workspace/discard','/workspace/pending','/workspace/run','/workspace/run-status','/workspace/run-cancel','/workspace/web-read','/workspace/browser'):
            if not secrets.compare_digest(self.headers.get('X-Workspace-Token',''),WORKSPACE_TOKEN):
                self.reject(403,'Workspace token required'); return
            if self.headers.get('Content-Type','').split(';')[0]!='application/json':
                self.reject(400,'JSON required');return
            try:
                length=self.headers.get('Content-Length','0')
                if not re.fullmatch('[0-9]{1,7}',length) or not 0<int(length)<1024*1024:raise ValueError('Invalid request length')
                self.connection.settimeout(15)
                body=self.rfile.read(int(length))
                if len(body)!=int(length):raise ValueError('Incomplete body')
                obj=json.loads(body)
                if not isinstance(obj,dict):raise ValueError('Object required')
                if path=='/workspace/browser':
                    if not RUNTIME_CONFIG['public']['capabilities']['browser']:
                        self.reject(503,'Browser backend is disabled');return
                    browser_conn=http.client.HTTPConnection('browser',8093,timeout=60)
                    try:
                        browser_conn.request('POST','/rpc',json.dumps(obj).encode(),{'Content-Type':'application/json'})
                        reply=browser_conn.getresponse();data=reply.read(4*1024*1024)
                        self.send_response(reply.status);self.send_header('Content-Type','application/json; charset=utf-8');self.send_header('Content-Length',str(len(data)));self.send_header('Cache-Control','no-store');self.end_headers();self.wfile.write(data);return
                    finally:browser_conn.close()
                if path=='/workspace/web-read':
                    result=inspect_public_page(obj.get('url',''))
                    data=json.dumps(result,ensure_ascii=False).encode()
                    self.send_response(200);self.send_header('Content-Type','application/json; charset=utf-8');self.send_header('Content-Length',str(len(data)));self.send_header('Cache-Control','no-store');self.end_headers();self.wfile.write(data);return
                is_run=path in ('/workspace/run','/workspace/run-status','/workspace/run-cancel')
                if is_run:
                    if RUNTIME_CONFIG['public']['executionBackend'] == 'disabled':
                        self.reject(503,'Execution backend is disabled');return
                    runtime=obj.get('runtime')
                    if runtime not in ('python','node','go','rust','typescript'):raise ValueError('Unsupported runtime')
                    target='runner-'+runtime
                    endpoint={'/workspace/run':'/run','/workspace/run-status':'/status','/workspace/run-cancel':'/cancel'}[path]
                elif path=='/workspace/tool':
                    if obj.get('action') not in ('list','read','write','mkdir','delete'):raise ValueError('Tool action is not allowed')
                else:
                    obj={'action':path.rsplit('/',1)[1],'ticket':obj.get('ticket','')}
                conn=http.client.HTTPConnection(target if is_run else 'workspace',8091 if is_run else 8090,timeout=20)
                try:
                    conn.request('POST',endpoint if is_run else '/rpc',json.dumps(obj).encode(),{'Content-Type':'application/json'})
                    result=conn.getresponse();data=result.read(4*1024*1024)
                    if result.status!=200:
                        self.send_response(result.status);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data);return
                finally:conn.close()
            except (ValueError,OSError,http.client.HTTPException) as exc:
                self.reject(400,'Workspace request failed: '+str(exc));return
        else:self.reject(404,'Path is not allowed');return
        self.send_response(200)
        self.send_header('Content-Type','application/json; charset=utf-8')
        self.send_header('Content-Length',str(len(data)))
        self.send_header('Cache-Control','no-store')
        self.send_header('X-Content-Type-Options','nosniff')
        self.end_headers();self.wfile.write(data)

    def reject(self, status, message):
        body = json.dumps({'error': {'type': 'invalid_request_error', 'message': message}}).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Connection', 'close')
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def forward(self):
        try:
            validate_headers(self.headers)
        except GuardError as exc:
            self.reject(400, str(exc)); return
        if self.headers.get('Host', '').lower() not in ALLOWED_HOSTS:
            self.reject(403, 'Host is not allowed'); return
        origin = self.headers.get('Origin')
        if origin:
            try:
                parsed = urllib.parse.urlsplit(origin)
            except ValueError:
                self.reject(403, 'Origin is not allowed'); return
            if parsed.scheme not in ('http', 'https') or parsed.hostname not in ('127.0.0.1', 'localhost'):
                self.reject(403, 'Origin is not allowed'); return
        try:
            path = urllib.parse.urlsplit(self.path).path
        except ValueError:
            self.reject(400, 'Malformed request target'); return
        if path.startswith('/workspace/'):
            self.workspace(path);return
        if self.command == 'GET' and path == '/client-config':
            data=json.dumps(RUNTIME_CONFIG['public'],ensure_ascii=False).encode()
            self.send_response(200);self.send_header('Content-Type','application/json; charset=utf-8');self.send_header('Content-Length',str(len(data)));self.send_header('Cache-Control','no-store');self.send_header('X-Content-Type-Options','nosniff');self.end_headers();self.wfile.write(data);return
        static = {'/markdown.js': ('markdown.js', 'text/javascript; charset=utf-8'), '/project-create.js': ('project-create.js', 'text/javascript; charset=utf-8'), '/runtime-config.js': ('runtime-config.js', 'text/javascript; charset=utf-8'), '/preferences.js': ('preferences.js', 'text/javascript; charset=utf-8'), '/easy.js': ('easy.js', 'text/javascript; charset=utf-8'), '/browser.js': ('browser.js', 'text/javascript; charset=utf-8'), '/web.js': ('web.js', 'text/javascript; charset=utf-8'), '/runner.js': ('runner.js', 'text/javascript; charset=utf-8'), '/manage.js': ('manage.js', 'text/javascript; charset=utf-8'), '/manage.css': ('manage.css', 'text/css; charset=utf-8'), '/agent.js': ('agent.js', 'text/javascript; charset=utf-8'), '/': ('index.html', 'text/html; charset=utf-8'), '/index.html': ('index.html', 'text/html; charset=utf-8'), '/chat.css': ('chat.css', 'text/css; charset=utf-8'), '/chat.js': ('chat.js', 'text/javascript; charset=utf-8')}
        if self.command == 'GET' and path in static:
            name, mime = static[path]
            content = (pathlib.Path(__file__).resolve().parent / 'static' / name).read_bytes()
            self.send_response(200)
            self.send_header('Content-Type', mime)
            self.send_header('Content-Length', str(len(content)))
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Content-Security-Policy', "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'")
            self.send_header('X-Content-Type-Options', 'nosniff')
            self.send_header('Referrer-Policy', 'no-referrer')
            self.end_headers()
            self.wfile.write(content)
            return
        allowed = ALLOWED_GET if self.command == 'GET' else ALLOWED_POST
        if path not in allowed:
            self.reject(404, 'Path is not allowed'); return
        length = self.headers.get('Content-Length', '0')
        if not re.fullmatch(r'[0-9]+', length) or len(length) > 20:
            self.reject(400, 'Invalid Content-Length'); return
        n = int(length)
        if n > MAX_BYTES:
            self.reject(413, 'Request body limit exceeded'); return
        self.connection.settimeout(1800)
        try:
            body = self.rfile.read(n) if n else b''
        except (TimeoutError, OSError):
            self.reject(400, 'Incomplete request body'); return
        if len(body) != n:
            self.reject(400, 'Incomplete request body'); return
        if self.command == 'POST':
            try:
                validate_json(body, path)
            except GuardError as exc:
                self.reject(400, str(exc)); return
        upstream = http.client.HTTPConnection(UPSTREAM, UPSTREAM_PORT, timeout=1800)
        sent = False
        try:
            upstream.request(self.command, path, body=body or None, headers={'Content-Type': 'application/json'})
            response = upstream.getresponse()
            self.send_response(response.status)
            self.send_header('Content-Type', response.getheader('Content-Type', 'application/json'))
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Connection', 'close')
            self.end_headers()
            sent = True
            while chunk := response.read1(65536):
                self.wfile.write(chunk)
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception:
            if not sent:
                self.reject(502, 'Model service unavailable')
        finally:
            upstream.close()
            self.close_connection = True

    do_GET = forward
    do_POST = forward

if __name__ == '__main__':
    http.server.ThreadingHTTPServer(('0.0.0.0', 8080), Proxy).serve_forever()
